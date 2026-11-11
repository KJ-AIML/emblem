//! Picture in picture (F9) through `Engine::execute` and `Engine::on_web_event`, with the real
//! registry and the fakes of `emblem-testkit`: `pip.toggle` (⇧⌘P) asks the selected page to float
//! its largest playing video (or to put it back) and waits (`Pending`, a 5 s timer on the same
//! reply) for one of five fixed words; with the `float_on_leave` flag on, leaving a tab for another
//! asks the tab that was left to *start* floating, silently. `Tab::pip` says which tabs float, so
//! the sleeper leaves them awake (R1).
//!
//! Every step checks that the state tells the truth about the web views (R1) and that the engine
//! refused no effect for an internal page.

use std::error::Error;
use std::sync::Arc;

use emblem_blueprint::{Flags, Settings};
use emblem_domain::{BrowserState, Life, Tab};
use emblem_engine::{
    Call, Effect, Engine, EngineError, INTERNAL_PAGE_REFUSED, Outcome, PipAnswer, Registry,
    WebEvent, cmds,
};
use emblem_primitives::{ErrorCode, ReplyId, SiteUrl, TabId};
use emblem_store::Record;
use emblem_testkit::{FakeClock, FakeHost, FakeWeb};
use serde_json::{Value, json};

type Res<T> = Result<T, Box<dyn Error>>;

const SITE: &str = "https://video.example/watch";
const OTHER: &str = "https://other.example/";

struct W {
    engine: Engine,
    web: FakeWeb,
    host: FakeHost,
    clock: Arc<FakeClock>,
}

impl W {
    fn new() -> Res<W> {
        W::with_state(BrowserState::default())
    }

    /// The same with `float_on_leave` turned on, as the Settings switch does.
    fn floating() -> Res<W> {
        W::with_state(BrowserState {
            settings: Settings {
                flags: Flags {
                    float_on_leave: true,
                    ..Flags::default()
                },
                ..Settings::default()
            },
            ..BrowserState::default()
        })
    }

    fn test_world() -> Res<W> {
        W::with_state(BrowserState {
            world_is_test: true,
            ..BrowserState::default()
        })
    }

    fn with_state(state: BrowserState) -> Res<W> {
        let clock = Arc::new(FakeClock::new(1_000));
        Ok(W {
            engine: Engine::new(Registry::build(cmds::all())?, state, clock.clone()),
            web: FakeWeb::new(),
            host: FakeHost::new(),
            clock,
        })
    }

    fn state(&self) -> &BrowserState {
        self.engine.snapshot()
    }

    fn tab(&self, id: TabId) -> Res<&Tab> {
        Ok(self
            .state()
            .strip
            .get(id)
            .ok_or_else(|| format!("no tab {}", id.0))?)
    }

    fn pip(&self, id: TabId) -> Res<bool> {
        Ok(self.tab(id)?.pip)
    }

    fn selected(&self) -> Option<TabId> {
        self.state().strip.selected
    }

    fn check(&self) -> Result<(), EngineError> {
        let mut in_state: Vec<TabId> = self
            .state()
            .strip
            .tabs
            .iter()
            .filter(|t| t.life.has_view())
            .map(|t| t.id)
            .collect();
        in_state.sort();
        let internal_with_view = self
            .state()
            .strip
            .tabs
            .iter()
            .any(|t| t.life == Life::Internal && t.life.has_view());
        let refused = self
            .engine
            .last_effect_errors()
            .iter()
            .any(|e| e.message.starts_with(INTERNAL_PAGE_REFUSED));
        if in_state != self.web.live() || internal_with_view || refused {
            return Err(EngineError::new(
                ErrorCode::Internal,
                format!(
                    "state {in_state:?} vs web {:?}, internal with view {internal_with_view}, \
                     refused {refused}",
                    self.web.live()
                ),
            ));
        }
        Ok(())
    }

    fn exec(&mut self, id: &str, params: Value, call: Call) -> Result<Outcome<Value>, EngineError> {
        let out = self
            .engine
            .execute(id, params, call, &mut self.web, &mut self.host);
        self.check()?;
        out
    }

    fn ready(&mut self, id: &str, params: Value, call: Call) -> Result<Value, EngineError> {
        match self.exec(id, params, call)? {
            Outcome::Ready(v) => Ok(v),
            Outcome::Pending(r) => Err(EngineError::new(
                ErrorCode::Internal,
                format!("unexpected Pending({})", r.0),
            )),
        }
    }

    fn ui(&mut self, id: &str, params: Value) -> Result<Value, EngineError> {
        self.ready(id, params, Call::ui())
    }

    /// `pip.toggle` from the window on `tab`: the reply it waits on.
    fn toggle(&mut self, tab: TabId) -> Res<ReplyId> {
        match self.exec("pip.toggle", json!({ "id": tab.0 }), Call::ui())? {
            Outcome::Pending(r) => Ok(r),
            Outcome::Ready(v) => Err(format!("expected Pending, got Ready({v})").into()),
        }
    }

    fn web_event(&mut self, e: WebEvent) -> Result<(), EngineError> {
        let out = self.engine.on_web_event(e, &mut self.web, &mut self.host);
        self.check()?;
        out
    }

    /// The page answered request `reply` with `answer`.
    fn answered(&mut self, reply: ReplyId, answer: PipAnswer) -> Result<(), EngineError> {
        self.web_event(WebEvent::PipResult { reply, answer })
    }

    fn timer(&mut self, reply: ReplyId) -> Result<(), EngineError> {
        self.web_event(WebEvent::TimerFired { reply })
    }

    /// `tab.new` with `url` from the window: the new tab, loaded and selected.
    fn open(&mut self, url: &str) -> Res<TabId> {
        let out = self.ui("tab.new", json!({ "url": url }))?;
        Ok(serde_json::from_value(out["id"].clone())?)
    }

    fn select(&mut self, tab: TabId) -> Result<(), EngineError> {
        self.ui("tab.select", json!({ "id": tab.0 })).map(drop)
    }

    /// The reply every answer for `reply` carries, exactly one.
    fn answer(&self, reply: ReplyId) -> Res<Result<Value, EngineError>> {
        let all: Vec<_> = self
            .host
            .replies
            .iter()
            .filter(|(r, _)| *r == reply)
            .map(|(_, v)| v.clone())
            .collect();
        match all.as_slice() {
            [one] => Ok(one.clone()),
            other => Err(format!("{} answers for reply {}", other.len(), reply.0).into()),
        }
    }

    fn answers_to(&self, reply: ReplyId) -> usize {
        self.host
            .replies
            .iter()
            .filter(|(r, _)| *r == reply)
            .count()
    }

    /// Every `PictureInPicture` effect, in order: (tab, only_start, reply).
    fn asked(&self) -> Vec<(TabId, bool, ReplyId)> {
        self.web
            .applied
            .iter()
            .filter_map(|e| match e {
                Effect::PictureInPicture {
                    tab,
                    only_start,
                    reply,
                } => Some((*tab, *only_start, *reply)),
                _ => None,
            })
            .collect()
    }

    /// Every timer: (after_ms, reply).
    fn timers(&self) -> Vec<(u64, ReplyId)> {
        self.web
            .applied
            .iter()
            .filter_map(|e| match e {
                Effect::Timer { after_ms, reply } => Some((*after_ms, *reply)),
                _ => None,
            })
            .collect()
    }

    /// Writes the host was asked to make.
    fn written(&self) -> usize {
        self.host
            .persisted
            .iter()
            .filter(|r| !matches!(r, Record::Session(_) | Record::Settings(_)))
            .count()
    }
}

fn code(r: &Result<Value, EngineError>) -> Option<ErrorCode> {
    r.as_ref().err().map(|e| e.code)
}

fn outcome(r: &Result<Value, EngineError>) -> Option<String> {
    r.as_ref()
        .ok()
        .and_then(|v| v["outcome"].as_str().map(str::to_owned))
}

/// The next reply id the state would hand out (the generator's `reply` counter): it moves only for
/// a command that registers something to wait for.
fn next_reply(w: &W) -> u64 {
    let text = format!("{:?}", w.state().ids);
    text.split("reply: ")
        .nth(1)
        .and_then(|rest| rest.split(',').next())
        .and_then(|n| n.trim().parse().ok())
        .unwrap_or(0)
}

fn url(s: &str) -> Res<SiteUrl> {
    Ok(SiteUrl::parse(s)?)
}

// ---- the plan's own tests --------------------------------------------------------------------

#[test]
fn pip_unavailable_without_capability() -> Res<()> {
    // A web engine that cannot enable picture in picture (`Capabilities::pip` false, which the app
    // copies into the state): a press would end with nothing floating, so it is refused up front,
    // in words that are honest about why, and nothing is asked of the page.
    let mut w = W::with_state(BrowserState {
        pip_missing: true,
        ..BrowserState::default()
    })?;
    let tab = w.open(SITE)?;
    let err = w
        .exec("pip.toggle", json!({ "id": tab.0 }), Call::ui())
        .err()
        .ok_or("a press with no picture in picture must be refused")?;
    assert_eq!(err.code, ErrorCode::Unavailable);
    assert_eq!(
        err.message,
        "Picture in picture is not available on this version of macOS"
    );
    assert_eq!(w.asked(), []);
    assert_eq!(w.timers(), [], "no timer without a pending request");
    // The bench's twin refuses for the same reason (a test world), and the engine's own leave
    // refuses it too, with the flag on.
    let mut t = W::with_state(BrowserState {
        pip_missing: true,
        world_is_test: true,
        ..BrowserState::default()
    })?;
    let tab = t.open(SITE)?;
    let err = t
        .exec("pip.toggleForTest", json!({ "id": tab.0 }), Call::script())
        .err()
        .ok_or("the test command refuses too")?;
    assert_eq!(err.code, ErrorCode::Unavailable);
    assert_eq!(t.asked(), []);
    let mut f = W::with_state(BrowserState {
        pip_missing: true,
        settings: Settings {
            flags: Flags {
                float_on_leave: true,
                ..Flags::default()
            },
            ..Settings::default()
        },
        ..BrowserState::default()
    })?;
    let first = f.open(SITE)?;
    f.open(OTHER)?;
    assert_eq!(
        f.asked(),
        [],
        "leaving {first:?} asks nothing without the capability"
    );
    // The same engine with the capability asks, so the refusals above are the capability's.
    let mut ok = W::new()?;
    let tab = ok.open(SITE)?;
    assert!(ok.toggle(tab).is_ok());
    assert_eq!(ok.asked().len(), 1);
    Ok(())
}

// ---- starting a press ------------------------------------------------------------------------

#[test]
fn a_press_asks_the_page_and_waits_with_a_timer() -> Res<()> {
    let mut w = W::new()?;
    let tab = w.open(SITE)?;
    let reply = w.toggle(tab)?;
    // The page is asked under the reply's number, to start or stop (not only start), and the same
    // reply carries the timeout: 5 seconds, and nothing else.
    assert_eq!(w.asked(), [(tab, false, reply)]);
    assert_eq!(w.timers(), [(5_000, reply)]);
    assert_eq!(w.answers_to(reply), 0, "nothing is answered yet");
    // Nothing floats until the page says it does, and nothing was written.
    assert!(!w.pip(tab)?);
    assert_eq!(w.written(), 0);
    // The selected tab is the default target.
    let again = match w.exec("pip.toggle", json!({}), Call::ui())? {
        Outcome::Pending(r) => r,
        Outcome::Ready(v) => return Err(format!("Ready({v})").into()),
    };
    assert_eq!(w.asked().last(), Some(&(tab, false, again)));
    Ok(())
}

#[test]
fn a_press_is_refused_where_there_is_no_video_page_to_ask() -> Res<()> {
    let mut w = W::new()?;
    let web = w.open(SITE)?;
    let blank = w.ui("tab.new", json!({}))?;
    let blank: TabId = serde_json::from_value(blank["id"].clone())?;
    let history = w.ui("page.open", json!({ "page": "history" }))?;
    let history: TabId = serde_json::from_value(history["id"].clone())?;
    let file = w.open("file:///Users/me/a.html")?;
    let about = w.open("about:blank")?;
    // A reader tab (JavaScript off, no video): the article of the first page.
    w.select(web)?;
    let toggle = match w.exec("reader.toggle", json!({ "id": web.0 }), Call::ui())? {
        Outcome::Pending(r) => r,
        Outcome::Ready(v) => return Err(format!("Ready({v})").into()),
    };
    let body: String = (1..=4)
        .map(|n| {
            format!(
                "<p>Paragraph number {n} of the article is a sentence of a decent length, written \
                 so that the extractor counts it as prose and the article as an article.</p>"
            )
        })
        .collect();
    w.web_event(WebEvent::EvalResult {
        reply: toggle,
        value: Ok(format!(
            "{SITE}\n<html><head><title>Story</title></head><body><article><h1>Story</h1>{body}\
             </article></body></html>"
        )),
    })?;
    let reader = w
        .state()
        .strip
        .tabs
        .iter()
        .find(|t| t.is_reader())
        .map(|t| t.id)
        .ok_or("no reader tab")?;
    // A tab asleep (16 minutes in the background), a record that never loaded and a crashed page.
    let asleep = w.open("https://asleep.example/")?;
    let _awake = w.open(OTHER)?;
    w.clock.advance(16 * 60_000);
    w.ready("tabs.tick", json!({}), Call::internal())?;
    assert_eq!(w.tab(asleep)?.life, Life::Sleeping);

    let before = w.asked().len();
    for (tab, why) in [
        (blank, "a blank tab"),
        (history, "an internal page"),
        (file, "a file"),
        (about, "about:blank"),
        (reader, "a reader tab"),
        (asleep, "a sleeping tab"),
    ] {
        let err = w
            .exec("pip.toggle", json!({ "id": tab.0 }), Call::ui())
            .err()
            .ok_or_else(|| format!("{why} must be refused"))?;
        assert_eq!(err.code, ErrorCode::Unavailable, "{why}");
        assert_eq!(
            err.message, "Picture in picture is not available on this page",
            "{why}"
        );
    }
    assert_eq!(w.asked().len(), before, "nothing was asked of any of them");
    // A tab that is not there.
    assert_eq!(
        w.exec("pip.toggle", json!({ "id": 999 }), Call::ui())
            .err()
            .map(|e| e.code),
        Some(ErrorCode::NotFound)
    );
    // The command is the window's: a script cannot press the key.
    assert_eq!(
        w.exec("pip.toggle", json!({ "id": web.0 }), Call::script())
            .err()
            .map(|e| e.code),
        Some(ErrorCode::SurfaceDenied)
    );
    // The page that has a video and a view is fine (woken first: the quarter of an hour put it to
    // sleep), and so is a private tab (nothing is written).
    w.select(web)?;
    assert!(w.toggle(web).is_ok());
    let private = w.ui("tab.newPrivate", json!({}))?;
    let private: TabId = serde_json::from_value(private["id"].clone())?;
    w.ui("tab.navigate", json!({ "id": private.0, "url": SITE }))?;
    assert!(w.toggle(private).is_ok());
    assert_eq!(w.written(), 0);
    Ok(())
}

#[test]
fn a_crashed_tab_has_no_page_to_ask() -> Res<()> {
    let mut w = W::new()?;
    let a = w.open(SITE)?;
    let _b = w.open(OTHER)?;
    // `a` is off screen with a view; its page crashes and it rests as Crashed (no view).
    w.web_event(WebEvent::ContentCrashed { tab: a })?;
    assert!(matches!(w.tab(a)?.life, Life::Crashed { .. }));
    let err = w
        .exec("pip.toggle", json!({ "id": a.0 }), Call::ui())
        .err()
        .ok_or("a crashed tab must be refused")?;
    assert_eq!(err.code, ErrorCode::Unavailable);
    assert_eq!(w.asked(), []);
    Ok(())
}

// ---- the page's answer ------------------------------------------------------------------------

#[test]
fn each_of_the_five_answers_is_the_presss_answer() -> Res<()> {
    for (answer, word) in [
        (PipAnswer::Started, "started"),
        (PipAnswer::Stopped, "stopped"),
        (PipAnswer::NoVideo, "none"),
        (PipAnswer::Denied, "denied"),
        (PipAnswer::Error, "error"),
    ] {
        let mut w = W::new()?;
        let tab = w.open(SITE)?;
        let reply = w.toggle(tab)?;
        w.answered(reply, answer)?;
        let got = w.answer(reply)?;
        assert_eq!(outcome(&got).as_deref(), Some(word), "{got:?}");
        // Answered once; the timeout that comes after changes nothing.
        w.timer(reply)?;
        assert_eq!(w.answers_to(reply), 1, "{word}");
        // Only `started` makes a tab float.
        assert_eq!(w.pip(tab)?, answer == PipAnswer::Started, "{word}");
        assert_eq!(w.written(), 0, "{word}");
    }
    Ok(())
}

#[test]
fn the_answers_that_say_nothing_floats_clear_a_tab_that_was_thought_to() -> Res<()> {
    // The script looks at `document.pictureInPictureElement` first: `stopped` ended it, `none` and
    // `denied` mean nothing floated when it looked. A flag that was stuck on (a leave that never
    // came) heals on the next press; `error` says nothing, so the flag stays.
    for (answer, floats) in [
        (PipAnswer::Started, true),
        (PipAnswer::Stopped, false),
        (PipAnswer::NoVideo, false),
        (PipAnswer::Denied, false),
        (PipAnswer::Error, true),
    ] {
        let mut w = W::new()?;
        let tab = w.open(SITE)?;
        w.web_event(WebEvent::PipChanged { tab, active: true })?;
        assert!(w.pip(tab)?);
        let reply = w.toggle(tab)?;
        w.answered(reply, answer)?;
        assert_eq!(w.pip(tab)?, floats, "{answer:?}");
    }
    Ok(())
}

#[test]
fn the_page_closing_the_floating_window_ends_the_floating() -> Res<()> {
    let mut w = W::new()?;
    let tab = w.open(SITE)?;
    let reply = w.toggle(tab)?;
    w.answered(reply, PipAnswer::Started)?;
    assert!(w.pip(tab)?);
    // The one-shot listener says the video left picture in picture.
    w.web_event(WebEvent::PipChanged { tab, active: false })?;
    assert!(!w.pip(tab)?);
    // A report about a tab that is gone, or one with no view, changes nothing and fails nothing.
    w.web_event(WebEvent::PipChanged {
        tab: TabId(999),
        active: false,
    })?;
    Ok(())
}

#[test]
fn a_report_that_a_tab_floats_when_it_has_no_view_is_late() -> Res<()> {
    let mut w = W::new()?;
    let a = w.open(SITE)?;
    let _b = w.open(OTHER)?;
    w.clock.advance(16 * 60_000);
    w.ready("tabs.tick", json!({}), Call::internal())?;
    assert_eq!(w.tab(a)?.life, Life::Sleeping);
    w.web_event(WebEvent::PipChanged {
        tab: a,
        active: true,
    })?;
    assert!(!w.pip(a)?, "a sleeping tab floats nothing");
    Ok(())
}

// ---- stale answers ----------------------------------------------------------------------------

#[test]
fn an_answer_for_a_page_that_moved_on_is_dropped() -> Res<()> {
    // The page commits another page while the press is out: the answer is about the page that
    // went. The reply says so (NotFound, which the window does not word) and nothing floats.
    let mut w = W::new()?;
    let tab = w.open(SITE)?;
    let reply = w.toggle(tab)?;
    w.web_event(WebEvent::Committed {
        tab,
        url: url(OTHER)?,
    })?;
    assert_eq!(code(&w.answer(reply)?), Some(ErrorCode::NotFound));
    w.answered(reply, PipAnswer::Started)?;
    assert_eq!(w.answers_to(reply), 1, "answered once, by the navigation");
    assert!(!w.pip(tab)?, "an old page's video floats nothing");
    Ok(())
}

#[test]
fn an_answer_for_a_page_the_person_sent_elsewhere_is_dropped() -> Res<()> {
    // `tab.navigate` moves `Tab::navs` at once; the page has not committed yet when the old
    // page's answer comes. `pip.finish` compares the count and drops it.
    let mut w = W::new()?;
    let tab = w.open(SITE)?;
    let reply = w.toggle(tab)?;
    w.ui("tab.navigate", json!({ "id": tab.0, "url": OTHER }))?;
    w.answered(reply, PipAnswer::Started)?;
    assert_eq!(code(&w.answer(reply)?), Some(ErrorCode::NotFound));
    assert!(!w.pip(tab)?);
    Ok(())
}

#[test]
fn finish_checks_the_page_against_what_the_press_captured() -> Res<()> {
    // Hand-made states, because the events cannot make them: the guard must hold on its own.
    let mut w = W::new()?;
    let tab = w.open(SITE)?;
    let navs = w.tab(tab)?.navs;
    // The page it was asked on: fine.
    let ok = w.ready(
        "pip.finish",
        json!({ "tab": tab.0, "navs": navs, "answer": "started" }),
        Call::internal(),
    )?;
    assert_eq!(ok["outcome"], json!("started"));
    assert!(w.pip(tab)?);
    w.web_event(WebEvent::PipChanged { tab, active: false })?;
    // Another page (one more navigation), a tab that is not there, and no view: all dropped.
    for (id, n) in [(tab.0, navs.wrapping_add(1)), (999, navs)] {
        let err = w
            .exec(
                "pip.finish",
                json!({ "tab": id, "navs": n, "answer": "started" }),
                Call::internal(),
            )
            .err()
            .ok_or("a stale answer must be dropped")?;
        assert_eq!(err.code, ErrorCode::NotFound, "{id} {n}");
    }
    assert!(!w.pip(tab)?);
    // The people's surfaces cannot call it.
    for call in [Call::ui(), Call::script()] {
        assert_eq!(
            w.exec(
                "pip.finish",
                json!({ "tab": tab.0, "navs": navs, "answer": "started" }),
                call
            )
            .err()
            .map(|e| e.code),
            Some(ErrorCode::SurfaceDenied)
        );
    }
    // Only the five words are an answer: anything else does not parse.
    for bad in ["Started", "", "started ", "yes", "<b>", "!too-large"] {
        assert_eq!(
            w.exec(
                "pip.finish",
                json!({ "tab": tab.0, "navs": navs, "answer": bad }),
                Call::internal()
            )
            .err()
            .map(|e| e.code),
            Some(ErrorCode::BadParams),
            "{bad:?}"
        );
    }
    Ok(())
}

#[test]
fn a_closed_tab_ends_the_wait() -> Res<()> {
    let mut w = W::new()?;
    let a = w.open(SITE)?;
    let _b = w.open(OTHER)?;
    let reply = w.toggle(a)?;
    w.ui("tab.close", json!({ "id": a.0 }))?;
    assert_eq!(code(&w.answer(reply)?), Some(ErrorCode::NotFound));
    // The page's answer and the timer that come after are moot.
    w.answered(reply, PipAnswer::Started)?;
    w.timer(reply)?;
    assert_eq!(w.answers_to(reply), 1);
    Ok(())
}

#[test]
fn a_crash_fails_the_press() -> Res<()> {
    let mut w = W::new()?;
    let tab = w.open(SITE)?;
    let reply = w.toggle(tab)?;
    w.web_event(WebEvent::ContentCrashed { tab })?;
    assert_eq!(code(&w.answer(reply)?), Some(ErrorCode::WebEngine));
    Ok(())
}

#[test]
fn a_web_engine_that_refuses_the_effect_fails_the_press_at_once() -> Res<()> {
    let mut w = W::new()?;
    let tab = w.open(SITE)?;
    w.web.refuse = Some(|e| matches!(e, Effect::PictureInPicture { .. }));
    let reply = w.toggle(tab)?;
    assert_eq!(code(&w.answer(reply)?), Some(ErrorCode::WebEngine));
    // The timer of a refused request, when it fires, changes nothing.
    w.timer(reply)?;
    assert_eq!(w.answers_to(reply), 1);
    Ok(())
}

// ---- the timeout ------------------------------------------------------------------------------

#[test]
fn a_page_that_never_answers_times_out() -> Res<()> {
    let mut w = W::new()?;
    let tab = w.open(SITE)?;
    let reply = w.toggle(tab)?;
    w.timer(reply)?;
    assert_eq!(code(&w.answer(reply)?), Some(ErrorCode::Timeout));
    // A late answer after the timeout is dropped, and floats nothing.
    w.answered(reply, PipAnswer::Started)?;
    assert_eq!(w.answers_to(reply), 1);
    assert!(!w.pip(tab)?);
    Ok(())
}

#[test]
fn a_late_timer_of_an_old_press_does_not_end_a_newer_one() -> Res<()> {
    let mut w = W::new()?;
    let tab = w.open(SITE)?;
    let old = w.toggle(tab)?;
    w.answered(old, PipAnswer::NoVideo)?;
    // The person presses again on the same tab; this request is out when the old one's timer fires.
    let new = w.toggle(tab)?;
    assert_ne!(old, new);
    w.timer(old)?;
    assert_eq!(w.answers_to(old), 1, "the old press was answered once");
    assert_eq!(w.answers_to(new), 0, "the new press still waits");
    // And it still works.
    w.answered(new, PipAnswer::Started)?;
    assert_eq!(outcome(&w.answer(new)?).as_deref(), Some("started"));
    assert!(w.pip(tab)?);
    // Its own timer is moot now.
    w.timer(new)?;
    assert_eq!(w.answers_to(new), 1);
    Ok(())
}

#[test]
fn a_timer_ends_only_the_request_it_belongs_to() -> Res<()> {
    // Two presses are out on the same tab at once (the window drops a repeat, a script need not):
    // the first one's timer fires and ends the first one only; the second goes on waiting, and is
    // answered by the page as if nothing had happened.
    let mut w = W::new()?;
    let tab = w.open(SITE)?;
    let first = w.toggle(tab)?;
    let second = w.toggle(tab)?;
    assert_ne!(first, second);
    w.timer(first)?;
    assert_eq!(code(&w.answer(first)?), Some(ErrorCode::Timeout));
    assert_eq!(w.answers_to(second), 0, "the second press still waits");
    w.answered(second, PipAnswer::Started)?;
    assert_eq!(outcome(&w.answer(second)?).as_deref(), Some("started"));
    assert!(w.pip(tab)?);
    // The same with the engine's own request pending beside a press.
    let mut w = W::floating()?;
    let a = w.open(SITE)?;
    let _b = w.open(OTHER)?;
    let (_, _, own) = *w.asked().last().ok_or("a was not asked")?;
    let press = w.toggle(a)?;
    w.timer(own)?;
    assert_eq!(w.answers_to(press), 0, "the press still waits");
    assert_eq!(
        w.answers_to(own),
        0,
        "the engine's own request says nothing"
    );
    w.answered(press, PipAnswer::NoVideo)?;
    assert_eq!(outcome(&w.answer(press)?).as_deref(), Some("none"));
    Ok(())
}

#[test]
fn a_late_timer_of_an_old_automatic_request_does_not_end_a_newer_one() -> Res<()> {
    let mut w = W::floating()?;
    let a = w.open(SITE)?;
    let b = w.open(OTHER)?;
    let (_, _, old) = *w.asked().last().ok_or("leaving a asked nothing")?;
    w.answered(old, PipAnswer::NoVideo)?;
    // Back to a, and away again: a second request for the same tab, while the first one's timer
    // is still to fire.
    w.select(a)?;
    w.select(b)?;
    let asked = w.asked();
    let (tab, _, new) = *asked.last().ok_or("no second request")?;
    assert_eq!(tab, a);
    assert_ne!(old, new);
    w.timer(old)?;
    // The new request is still pending: its answer is accepted and floats the tab.
    w.answered(new, PipAnswer::Started)?;
    assert!(w.pip(a)?);
    Ok(())
}

// ---- the engine's `float_on_leave` ------------------------------------------------------------

#[test]
fn with_the_flag_off_switching_tabs_asks_nothing_at_all() -> Res<()> {
    let mut w = W::new()?;
    assert!(!w.state().settings.flags.float_on_leave);
    let a = w.open(SITE)?;
    let b = w.open(OTHER)?;
    let c = w.open("https://third.example/")?;
    let replies_taken = next_reply(&w);
    // Every way of switching: select, next, previous, by number, a new tab, an internal page, the
    // one that is closed (the neighbour is selected), a reopened one.
    w.select(a)?;
    w.ui("tab.selectNext", json!({}))?;
    w.ui("tab.selectPrev", json!({}))?;
    w.ui("tab.selectIndex", json!({ "index": 2 }))?;
    w.ui("page.open", json!({ "page": "history" }))?;
    w.select(c)?;
    w.ui("tab.close", json!({ "id": c.0 }))?;
    w.ui("tab.reopen", json!({}))?;
    w.select(b)?;
    assert_eq!(w.asked(), [], "no picture in picture request, ever");
    assert_eq!(w.timers(), [], "no timer: nothing is pending");
    // No pending state either: not one reply id was taken for it.
    assert_eq!(next_reply(&w), replies_taken, "a reply id was taken");
    assert!(w.host.replies.is_empty());
    Ok(())
}

#[test]
fn with_the_flag_on_leaving_a_page_asks_it_to_start_floating() -> Res<()> {
    let mut w = W::floating()?;
    let a = w.open(SITE)?;
    assert_eq!(w.asked(), [], "the first tab was left by nothing");
    let b = w.open(OTHER)?;
    // `tab.new` selected b: a was left. It is asked to START (only_start), with a reply and the
    // 5 s timer on it, and nothing was answered to anyone.
    let asked = w.asked();
    let [(tab, only_start, reply)] = asked.as_slice() else {
        return Err(format!("{asked:?}").into());
    };
    assert_eq!((*tab, *only_start), (a, true));
    assert_eq!(w.timers(), [(5_000, *reply)]);
    assert_eq!(w.answers_to(*reply), 0);
    assert_eq!(w.selected(), Some(b));
    // Switching with the key does it too, in both directions.
    let before = w.asked().len();
    w.select(a)?;
    assert_eq!(w.asked().len(), before + 1);
    assert_eq!(w.asked().last().map(|(t, _, _)| *t), Some(b));
    w.ui("tab.selectNext", json!({}))?;
    assert_eq!(w.asked().last().map(|(t, _, _)| *t), Some(a));
    w.ui("tab.selectIndex", json!({ "index": 1 }))?;
    assert_eq!(w.asked().last().map(|(t, _, _)| *t), Some(b));
    Ok(())
}

#[test]
fn selecting_the_tab_that_is_already_selected_leaves_nothing() -> Res<()> {
    let mut w = W::floating()?;
    let a = w.open(SITE)?;
    let _b = w.open(OTHER)?;
    w.select(a)?;
    let before = w.asked().len();
    w.select(a)?;
    assert_eq!(w.asked().len(), before);
    Ok(())
}

#[test]
fn a_tab_that_cannot_float_is_not_asked() -> Res<()> {
    let mut w = W::floating()?;
    // Leave, in turn, a blank tab, an internal page, a file, an about page and a tab that floats.
    let blank = w.ui("tab.new", json!({}))?;
    let blank: TabId = serde_json::from_value(blank["id"].clone())?;
    let history = w.ui("page.open", json!({ "page": "history" }))?;
    let history: TabId = serde_json::from_value(history["id"].clone())?;
    let file = w.open("file:///Users/me/a.html")?;
    let about = w.open("about:blank")?;
    let floats = w.open(SITE)?;
    w.web_event(WebEvent::PipChanged {
        tab: floats,
        active: true,
    })?;
    for tab in [blank, history, file, about, floats] {
        w.select(tab)?;
        w.select(floats)?;
        w.select(tab)?;
    }
    let first = w.open("https://last.example/")?;
    assert_eq!(w.selected(), Some(first));
    for (tab, _, _) in w.asked() {
        assert!(
            ![blank, history, file, about].contains(&tab),
            "{tab:?} cannot float a video"
        );
    }
    // The tab thought to float is asked again when it is left (to start only, which never stops
    // a floating video): see `a_tab_thought_to_float_is_still_asked_when_it_is_left`.
    assert!(
        w.asked()
            .iter()
            .all(|(t, only_start, _)| *t != floats || *only_start)
    );
    Ok(())
}

/// Task 14 M-3 (Task 17): leaving a tab that `Tab::pip` says floats still asks its page to start
/// (only to start: a floating video is never stopped by it), so a leave event that was missed (the
/// flag stuck on) does not silently stop float-on-leave for that tab: the request heals it.
#[test]
fn a_tab_thought_to_float_is_still_asked_when_it_is_left() -> Res<()> {
    let mut w = W::floating()?;
    let a = w.open(SITE)?;
    // The page said it floats, and the leave event that should have followed never came.
    w.web_event(WebEvent::PipChanged {
        tab: a,
        active: true,
    })?;
    assert!(w.pip(a)?);
    let before = w.asked().len();
    let _b = w.open(OTHER)?;
    let asked = w.asked();
    assert_eq!(
        asked
            .get(before..)
            .map(|n| n.iter().map(|(t, o, _)| (*t, *o)).collect::<Vec<_>>()),
        Some(vec![(a, true)]),
        "{asked:?}"
    );
    Ok(())
}

#[test]
fn a_reader_tab_and_a_tab_with_no_view_are_not_asked() -> Res<()> {
    let mut w = W::floating()?;
    let page = w.open(SITE)?;
    let toggle = match w.exec("reader.toggle", json!({ "id": page.0 }), Call::ui())? {
        Outcome::Pending(r) => r,
        Outcome::Ready(v) => return Err(format!("Ready({v})").into()),
    };
    let body: String = (1..=4)
        .map(|n| {
            format!(
                "<p>Paragraph number {n} of the article is a sentence of a decent length, written \
                 so that the extractor counts it as prose and the article as an article.</p>"
            )
        })
        .collect();
    w.web_event(WebEvent::EvalResult {
        reply: toggle,
        value: Ok(format!(
            "{SITE}\n<html><head><title>Story</title></head><body><article><h1>Story</h1>{body}\
             </article></body></html>"
        )),
    })?;
    // The reader opened and took the selection. The person did not leave the page: reading mode is
    // the same page seen another way, so a muted loop does not float over the article they asked to
    // read: `page` is NOT asked.
    let reader = w
        .state()
        .strip
        .tabs
        .iter()
        .find(|t| t.is_reader())
        .map(|t| t.id)
        .ok_or("no reader tab")?;
    assert_eq!(w.selected(), Some(reader));
    assert_eq!(w.asked(), [], "reading mode asks nothing of its own page");
    // Leaving the reader asks nothing of it; closing it back to the page asks nothing either.
    w.select(page)?;
    assert_eq!(w.asked(), []);
    // Control: going from the page to any other tab is leaving it, and still asks (the reader is
    // only skipped when it is the tab the selection moved to).
    let other = w.open(OTHER)?;
    assert_eq!(w.selected(), Some(other));
    assert_eq!(w.asked().iter().filter(|(t, _, _)| *t == page).count(), 1);
    w.select(reader)?;
    // The reader of the page is not the page: leaving the OTHER tab for it asks the other tab, and
    // the reader's own source is not asked a second time.
    assert_eq!(w.asked().iter().filter(|(t, _, _)| *t == other).count(), 1);
    assert_eq!(w.asked().iter().filter(|(t, _, _)| *t == page).count(), 1);
    // An internal page and a new tab opened from the source still count as leaving it.
    w.select(page)?;
    let before = w.asked().len();
    w.ui("page.open", json!({ "page": "history" }))?;
    assert_eq!(
        w.asked()[before..]
            .iter()
            .filter(|(t, _, _)| *t == page)
            .count(),
        1
    );
    Ok(())
}

#[test]
fn a_private_tab_may_float_and_nothing_is_written() -> Res<()> {
    let mut w = W::floating()?;
    let private = w.ui("tab.newPrivate", json!({}))?;
    let private: TabId = serde_json::from_value(private["id"].clone())?;
    w.ui("tab.navigate", json!({ "id": private.0, "url": SITE }))?;
    let _other = w.open(OTHER)?;
    let asked = w.asked();
    let (tab, only_start, reply) = *asked.last().ok_or("a private tab was not asked")?;
    assert_eq!((tab, only_start), (private, true));
    w.answered(reply, PipAnswer::Started)?;
    assert!(w.pip(private)?);
    assert_eq!(w.written(), 0, "R4: a floating video is never written");
    assert!(
        !format!("{:?}", w.host.persisted).contains("video.example"),
        "a private page's address reached the writer"
    );
    Ok(())
}

#[test]
fn an_automatic_request_that_says_none_denied_error_or_nothing_is_silent() -> Res<()> {
    for answer in [
        Some(PipAnswer::NoVideo),
        Some(PipAnswer::Denied),
        Some(PipAnswer::Error),
        None,
    ] {
        let mut w = W::floating()?;
        let a = w.open(SITE)?;
        let _b = w.open(OTHER)?;
        let (_, _, reply) = *w.asked().last().ok_or("a was not asked")?;
        let replies = w.host.replies.len();
        match answer {
            Some(answer) => w.answered(reply, answer)?,
            None => w.timer(reply)?,
        }
        // Nothing was answered to anyone, nothing recorded, nothing floats, no effect was applied
        // beyond the request itself (no notice is the app's to show, and it is told nothing).
        assert_eq!(w.host.replies.len(), replies, "{answer:?}");
        assert!(!w.pip(a)?, "{answer:?}");
        assert_eq!(w.written(), 0, "{answer:?}");
        assert!(w.engine.last_effect_errors().is_empty(), "{answer:?}");
        // The wait is over: a second answer or the timer after it is moot.
        w.timer(reply)?;
        w.answered(reply, PipAnswer::Started)?;
        assert!(!w.pip(a)?, "{answer:?}");
        assert_eq!(w.host.replies.len(), replies, "{answer:?}");
    }
    Ok(())
}

#[test]
fn an_automatic_start_makes_the_tab_float_with_no_word_to_anyone() -> Res<()> {
    let mut w = W::floating()?;
    let a = w.open(SITE)?;
    let _b = w.open(OTHER)?;
    let (_, _, reply) = *w.asked().last().ok_or("a was not asked")?;
    let replies = w.host.replies.len();
    w.answered(reply, PipAnswer::Started)?;
    assert!(w.pip(a)?);
    assert_eq!(
        w.host.replies.len(),
        replies,
        "the person did not ask: no answer"
    );
    Ok(())
}

#[test]
fn an_automatic_answer_for_a_page_that_moved_on_or_a_tab_that_went_is_dropped_silently() -> Res<()>
{
    // Navigated since (Tab::navs).
    let mut w = W::floating()?;
    let a = w.open(SITE)?;
    let _b = w.open(OTHER)?;
    let (_, _, reply) = *w.asked().last().ok_or("a was not asked")?;
    let replies = w.host.replies.len();
    w.web_event(WebEvent::Committed {
        tab: a,
        url: url("https://elsewhere.example/")?,
    })?;
    w.answered(reply, PipAnswer::Started)?;
    assert!(!w.pip(a)?);
    assert_eq!(w.host.replies.len(), replies);
    // Navigated by the person: the count moved before the page committed anything.
    let mut w = W::floating()?;
    let a = w.open(SITE)?;
    let _b = w.open(OTHER)?;
    let (_, _, reply) = *w.asked().last().ok_or("a was not asked")?;
    let replies = w.host.replies.len();
    w.ui(
        "tab.navigate",
        json!({ "id": a.0, "url": "https://elsewhere.example/" }),
    )?;
    w.answered(reply, PipAnswer::Started)?;
    assert!(!w.pip(a)?);
    assert_eq!(w.host.replies.len(), replies);
    // The tab closed.
    let mut w = W::floating()?;
    let a = w.open(SITE)?;
    let _b = w.open(OTHER)?;
    let (_, _, reply) = *w.asked().last().ok_or("a was not asked")?;
    let replies = w.host.replies.len();
    w.ui("tab.close", json!({ "id": a.0 }))?;
    w.answered(reply, PipAnswer::Started)?;
    w.timer(reply)?;
    assert_eq!(w.host.replies.len(), replies);
    assert!(w.engine.snapshot().strip.get(a).is_none());
    // A web engine that refuses the request: no word either.
    let mut w = W::floating()?;
    let _a = w.open(SITE)?;
    w.web.refuse = Some(|e| matches!(e, Effect::PictureInPicture { .. }));
    let replies = w.host.replies.len();
    let _b = w.open(OTHER)?;
    assert_eq!(w.host.replies.len(), replies);
    Ok(())
}

#[test]
fn leave_runs_only_for_the_engine_with_the_flag_on() -> Res<()> {
    let mut off = W::new()?;
    let a = off.open(SITE)?;
    let err = off
        .exec("pip.leave", json!({ "tab": a.0 }), Call::internal())
        .err()
        .ok_or("the flag is off: nothing is started")?;
    assert_eq!(err.code, ErrorCode::Unavailable);
    assert_eq!(off.asked(), []);
    let mut on = W::floating()?;
    let a = on.open(SITE)?;
    assert_eq!(
        on.exec("pip.leave", json!({ "tab": 999 }), Call::internal())
            .err()
            .map(|e| e.code),
        Some(ErrorCode::NotFound)
    );
    for call in [Call::ui(), Call::script()] {
        assert_eq!(
            on.exec("pip.leave", json!({ "tab": a.0 }), call)
                .err()
                .map(|e| e.code),
            Some(ErrorCode::SurfaceDenied)
        );
    }
    Ok(())
}

#[test]
fn the_settings_switch_turns_it_on_and_off_and_is_saved() -> Res<()> {
    let mut w = W::new()?;
    let a = w.open(SITE)?;
    let b = w.open(OTHER)?;
    w.select(a)?;
    assert_eq!(w.asked(), [], "off in a new profile: leaving asks nothing");
    // The Settings switch is `settings.set {key: "flags.float_on_leave"}`: written, and in force at once.
    w.ui(
        "settings.set",
        json!({ "key": "flags.float_on_leave", "value": true }),
    )?;
    assert!(w.state().settings.flags.float_on_leave);
    assert!(
        w.host
            .persisted
            .iter()
            .any(|r| matches!(r, Record::Settings(s) if s.flags.float_on_leave)),
        "the switch is saved with the settings"
    );
    w.select(b)?;
    assert_eq!(
        w.asked().iter().map(|(t, _, _)| *t).collect::<Vec<_>>(),
        [a]
    );
    // And off again: nothing more is asked.
    w.ui(
        "settings.set",
        json!({ "key": "flags.float_on_leave", "value": false }),
    )?;
    w.select(a)?;
    w.select(b)?;
    assert_eq!(w.asked().len(), 1, "off again: no request");
    Ok(())
}

// ---- the sleeper (R1) -------------------------------------------------------------------------

#[test]
fn a_floating_tab_is_not_put_to_sleep_and_the_others_are_as_before() -> Res<()> {
    let mut w = W::new()?;
    let floats = w.open(SITE)?;
    let plain = w.open("https://plain.example/")?;
    let current = w.open(OTHER)?;
    w.web_event(WebEvent::PipChanged {
        tab: floats,
        active: true,
    })?;
    // A quarter of an hour later, and under every pressure.
    w.clock.advance(16 * 60_000);
    let slept = w.ready("tabs.tick", json!({}), Call::internal())?;
    assert_eq!(slept["slept"], json!([plain.0]), "{slept}");
    assert_eq!(w.tab(floats)?.life, Life::Background);
    assert_eq!(w.tab(plain)?.life, Life::Sleeping);
    assert_eq!(w.tab(current)?.life, Life::Active);
    for level in ["warning", "critical"] {
        w.ready(
            "tabs.memoryPressure",
            json!({ "level": level }),
            Call::internal(),
        )?;
    }
    assert_eq!(
        w.tab(floats)?.life,
        Life::Background,
        "floating, even under critical pressure"
    );
    assert!(w.pip(floats)?);
    Ok(())
}

#[test]
fn a_floating_tab_that_navigates_becomes_sleepable_when_the_page_commits_not_when_it_is_asked()
-> Res<()> {
    let mut w = W::new()?;
    let floats = w.open(SITE)?;
    let _current = w.open(OTHER)?;
    w.web_event(WebEvent::PipChanged {
        tab: floats,
        active: true,
    })?;
    w.clock.advance(16 * 60_000);
    let slept = w.ready("tabs.tick", json!({}), Call::internal())?;
    assert_eq!(slept["slept"], json!([]));
    // The navigation is asked for (the real path: `tab.navigate`, which moves `Tab::navs` and emits
    // `TabNavigated` at once): nothing has committed, the old page and its floating window are
    // still there, so the tab is still not slept (the brief: clear on commit).
    w.ui(
        "tab.navigate",
        json!({ "id": floats.0, "url": "https://elsewhere.example/" }),
    )?;
    assert!(w.pip(floats)?, "asked for is not committed");
    let slept = w.ready("tabs.tick", json!({}), Call::internal())?;
    assert_eq!(slept["slept"], json!([]));
    // A navigation to a refused address: the web engine never commits it, and the old page stays.
    // A `#fragment` of the page itself is the same document: no commit either. Both leave it set,
    // under critical pressure too.
    w.ui(
        "tab.navigate",
        json!({ "id": floats.0, "url": "http://127.0.0.1:9/x" }),
    )?;
    w.ui(
        "tab.navigate",
        json!({ "id": floats.0, "url": format!("{SITE}#frag") }),
    )?;
    assert!(w.pip(floats)?);
    let slept = w.ready(
        "tabs.memoryPressure",
        json!({ "level": "critical" }),
        Call::internal(),
    )?;
    assert_eq!(slept["slept"], json!([]));
    // The page commits another page: its video (and the floating window) is gone.
    w.web_event(WebEvent::Committed {
        tab: floats,
        url: url("https://elsewhere.example/")?,
    })?;
    assert!(!w.pip(floats)?);
    let slept = w.ready("tabs.tick", json!({}), Call::internal())?;
    assert_eq!(slept["slept"], json!([floats.0]));
    assert_eq!(w.tab(floats)?.life, Life::Sleeping);
    // Sleeping left nothing floating, and a late report does not bring it back.
    w.web_event(WebEvent::PipChanged {
        tab: floats,
        active: true,
    })?;
    assert!(!w.pip(floats)?);
    Ok(())
}

#[test]
fn a_floating_tab_that_is_closed_is_reopened_not_floating() -> Res<()> {
    let mut w = W::new()?;
    let floats = w.open(SITE)?;
    let _current = w.open(OTHER)?;
    w.web_event(WebEvent::PipChanged {
        tab: floats,
        active: true,
    })?;
    w.ui("tab.close", json!({ "id": floats.0 }))?;
    w.ui("tab.reopen", json!({}))?;
    assert!(!w.pip(floats)?);
    Ok(())
}

// ---- the native truth (I-1) -------------------------------------------------------------------

/// A world with three tabs: `floats` (background, `Tab::pip` set by a `started` answer), `plain`
/// (background) and `current` (selected), a quarter of an hour on.
fn three_tabs() -> Res<(W, TabId, TabId, TabId)> {
    let mut w = W::new()?;
    let floats = w.open(SITE)?;
    let plain = w.open("https://plain.example/")?;
    let current = w.open(OTHER)?;
    let reply = w.toggle(floats)?;
    w.answered(reply, PipAnswer::Started)?;
    assert!(w.pip(floats)?);
    w.web.pip_native.insert(floats, true);
    w.clock.advance(16 * 60_000);
    Ok((w, floats, plain, current))
}

#[test]
fn a_page_that_swallows_the_leave_event_does_not_keep_its_tab_awake() -> Res<()> {
    // The page stops the `leavepictureinpicture` event (a capture-phase `stopImmediatePropagation`),
    // so our listener never reports it: the flag stays on after the window closed (before: stuck
    // true, and the tab was never slept while a plain background tab was). The web engine says the
    // window is gone, and the sleeper believes it.
    let (mut w, floats, plain, _current) = three_tabs()?;
    w.web.pip_native.insert(floats, false);
    assert!(
        w.pip(floats)?,
        "the engine still believes it floats: no event came"
    );
    let slept = w.ready(
        "tabs.memoryPressure",
        json!({ "level": "critical" }),
        Call::internal(),
    )?;
    assert_eq!(
        slept["slept"],
        json!([floats.0, plain.0]),
        "both go, oldest first"
    );
    assert_eq!(w.tab(floats)?.life, Life::Sleeping);
    assert!(!w.pip(floats)?, "and the flag went with the view");
    Ok(())
}

/// Task 14 M-5 (Task 17): a sleeper call that is refused (not available here, or params it does not
/// take) leaves no trace: the web engine is not asked what floats and no `PipChanged` is applied,
/// so the flag stays as it was. The same call accepted does both, as before.
#[test]
fn a_refused_sleeper_call_does_not_sync_what_floats() -> Res<()> {
    let (mut w, floats, _plain, _current) = three_tabs()?;
    w.web.pip_native.insert(floats, false);
    let asked = w.web.pip_asked.borrow().len();
    // A test-world command on the real world: refused by `available`.
    let refused = w.exec(
        "tabs.pressureForTest",
        json!({ "level": "critical" }),
        Call::script(),
    );
    assert!(refused.is_err(), "{refused:?}");
    // A parameter the command does not take: refused by `check_params`.
    let refused = w.exec(
        "tabs.memoryPressure",
        json!({ "level": "critical", "extra": 1 }),
        Call::internal(),
    );
    assert_eq!(refused.err().map(|e| e.code), Some(ErrorCode::BadParams));
    assert!(w.pip(floats)?, "a refused call changed the flag");
    assert_eq!(
        w.web.pip_asked.borrow().len(),
        asked,
        "a refused call asked"
    );
    // Accepted, it asks and follows the web engine.
    w.ready(
        "tabs.memoryPressure",
        json!({ "level": "warning" }),
        Call::internal(),
    )?;
    assert!(w.web.pip_asked.borrow().len() > asked);
    assert!(!w.pip(floats)?);
    Ok(())
}

#[test]
fn a_forged_leave_event_does_not_free_a_floating_tab_to_the_sleeper() -> Res<()> {
    // A leave that was not the video's (one a page dispatched, if it ever reached us) cleared the
    // flag while the window was still up. The web engine says it floats: not slept, flag restored.
    let (mut w, floats, plain, _current) = three_tabs()?;
    w.web_event(WebEvent::PipChanged {
        tab: floats,
        active: false,
    })?;
    assert!(!w.pip(floats)?, "the event cleared it");
    let slept = w.ready(
        "tabs.memoryPressure",
        json!({ "level": "critical" }),
        Call::internal(),
    )?;
    assert_eq!(slept["slept"], json!([plain.0]), "only the plain tab goes");
    assert_eq!(w.tab(floats)?.life, Life::Background);
    assert!(w.pip(floats)?, "the flag follows the web engine again");
    Ok(())
}

#[test]
fn a_video_the_page_floated_by_itself_or_a_late_answer_is_not_slept() -> Res<()> {
    // `Tab::pip` is false (nothing of ours started it: the person used the page's own control, or
    // the `started` answer came after the timeout and was dropped); the web engine says it floats.
    let mut w = W::new()?;
    let tab = w.open(SITE)?;
    let plain = w.open("https://plain.example/")?;
    let _current = w.open(OTHER)?;
    assert!(!w.pip(tab)?);
    w.web.pip_native.insert(tab, true);
    w.clock.advance(16 * 60_000);
    let slept = w.ready("tabs.tick", json!({}), Call::internal())?;
    assert_eq!(slept["slept"], json!([plain.0]));
    assert!(w.pip(tab)?, "now known");
    // The late `started`: the press timed out, then the page answered.
    let mut w = W::new()?;
    let tab = w.open(SITE)?;
    let _current = w.open(OTHER)?;
    let reply = w.toggle(tab)?;
    w.timer(reply)?;
    w.answered(reply, PipAnswer::Started)?;
    assert!(!w.pip(tab)?, "the late answer is dropped");
    w.web.pip_native.insert(tab, true);
    w.clock.advance(16 * 60_000);
    let slept = w.ready("tabs.tick", json!({}), Call::internal())?;
    assert_eq!(slept["slept"], json!([]));
    assert!(w.pip(tab)?);
    Ok(())
}

/// Task 14 M-1 (R5): the native read is a port call like any other, so a web engine that panics
/// in `pip_active` is caught (`guarded`): the call answers, nothing unwinds out of
/// `Engine::execute`, and the flag decides as if there were no native answer.
#[test]
fn a_panicking_native_read_is_guarded_and_the_flag_decides() -> Res<()> {
    let (mut w, floats, plain, _current) = three_tabs()?;
    w.web.pip_panics = true;
    let slept = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        w.ready("tabs.tick", json!({}), Call::internal())
    }))
    .map_err(|_| "a panic in pip_active unwound out of Engine::execute")??;
    assert_eq!(slept["slept"], json!([plain.0]));
    assert!(w.pip(floats)?, "the flag kept the floating tab awake");
    assert!(!w.web.pip_asked.borrow().is_empty(), "it was asked");
    Ok(())
}

#[test]
fn without_a_native_answer_the_flag_decides_as_before() -> Res<()> {
    // `None`: no view, a web engine without the SPI. A flag that is on keeps the tab awake, one that
    // is off lets it sleep.
    let (mut w, floats, plain, _current) = three_tabs()?;
    w.web.pip_native.clear();
    let slept = w.ready("tabs.tick", json!({}), Call::internal())?;
    assert_eq!(slept["slept"], json!([plain.0]));
    assert!(w.pip(floats)?);
    w.web_event(WebEvent::PipChanged {
        tab: floats,
        active: false,
    })?;
    let slept = w.ready("tabs.tick", json!({}), Call::internal())?;
    assert_eq!(slept["slept"], json!([floats.0]));
    Ok(())
}

#[test]
fn the_web_engine_is_asked_only_when_the_sleeper_runs_and_only_of_its_candidates() -> Res<()> {
    let mut w = W::new()?;
    let old = w.open(SITE)?;
    let older = w.open("https://older.example/")?;
    w.clock.advance(16 * 60_000);
    let fresh = w.open("https://fresh.example/")?;
    let current = w.open(OTHER)?;
    // Nothing the person or a page does asks the web engine: not a press, an answer, a switch, a
    // navigation, an event.
    let reply = w.toggle(old)?;
    w.answered(reply, PipAnswer::NoVideo)?;
    w.select(old)?;
    w.select(fresh)?;
    w.ui("tab.navigate", json!({ "id": older.0, "url": OTHER }))?;
    w.web_event(WebEvent::PipChanged {
        tab: old,
        active: true,
    })?;
    assert_eq!(*w.web.pip_asked.borrow(), [], "nothing at idle");
    // A surface that may not call the sleeper asks nothing either.
    for call in [Call::ui(), Call::script()] {
        let denied = w.exec("tabs.tick", json!({}), call).err().map(|e| e.code);
        assert_eq!(denied, Some(ErrorCode::SurfaceDenied));
    }
    assert_eq!(*w.web.pip_asked.borrow(), []);
    // The tick asks about the tabs due under normal pressure: the old ones, not the fresh one, not
    // the selected one. (Selecting stamps a tab as just used, so the clock moves first and the
    // fresh tab is selected after it.)
    w.clock.advance(16 * 60_000);
    w.select(fresh)?;
    w.select(current)?;
    w.web.pip_asked.borrow_mut().clear();
    w.ready("tabs.tick", json!({}), Call::internal())?;
    let asked = w.web.pip_asked.borrow().clone();
    assert!(asked.contains(&old) && asked.contains(&older), "{asked:?}");
    assert!(
        !asked.contains(&fresh) && !asked.contains(&current),
        "{asked:?}"
    );
    // Critical pressure widens the list to the fresh one: the candidates of THAT pressure.
    w.web.pip_asked.borrow_mut().clear();
    w.ready(
        "tabs.memoryPressure",
        json!({ "level": "critical" }),
        Call::internal(),
    )?;
    // The tab the first tick slept (`older`) has no view and is not a candidate; `old` floats (the
    // event above) so it was kept and is asked again, and the fresh tab is new on the list.
    let asked = w.web.pip_asked.borrow().clone();
    assert_eq!(asked.len(), 2, "{asked:?}");
    assert!(asked.contains(&old) && asked.contains(&fresh) && !asked.contains(&older));
    // A call whose params are no pressure asks nothing.
    w.web.pip_asked.borrow_mut().clear();
    assert!(
        w.exec(
            "tabs.memoryPressure",
            json!({ "level": "loud" }),
            Call::internal()
        )
        .is_err()
    );
    assert_eq!(*w.web.pip_asked.borrow(), []);
    Ok(())
}

// ---- the test command -------------------------------------------------------------------------

#[test]
fn toggle_for_test_is_the_press_for_the_bench_in_test_worlds_only() -> Res<()> {
    // A real world: refused, and nothing is asked.
    let mut real = W::new()?;
    let tab = real.open(SITE)?;
    assert_eq!(
        real.exec("pip.toggleForTest", json!({ "id": tab.0 }), Call::script())
            .err()
            .map(|e| e.code),
        Some(ErrorCode::Unavailable)
    );
    assert_eq!(real.asked(), []);
    // A test world: the same request as the window's press, answered the same way.
    let mut w = W::test_world()?;
    let tab = w.ready("tab.new", json!({ "url": SITE }), Call::script())?;
    let tab: TabId = serde_json::from_value(tab["id"].clone())?;
    let reply = match w.exec("pip.toggleForTest", json!({ "id": tab.0 }), Call::script())? {
        Outcome::Pending(r) => r,
        Outcome::Ready(v) => return Err(format!("Ready({v})").into()),
    };
    assert_eq!(w.asked(), [(tab, false, reply)]);
    assert_eq!(w.timers(), [(5_000, reply)]);
    w.answered(reply, PipAnswer::Started)?;
    assert_eq!(outcome(&w.answer(reply)?).as_deref(), Some("started"));
    assert!(w.pip(tab)?);
    // The window's key is not the script's.
    assert_eq!(
        w.exec("pip.toggle", json!({ "id": tab.0 }), Call::script())
            .err()
            .map(|e| e.code),
        Some(ErrorCode::SurfaceDenied)
    );
    Ok(())
}

// ---- what a script can see --------------------------------------------------------------------

#[test]
fn window_probe_says_which_tab_floats() -> Res<()> {
    let mut w = W::test_world()?;
    let a = w.ready("tab.new", json!({ "url": SITE }), Call::script())?;
    let a: TabId = serde_json::from_value(a["id"].clone())?;
    let probe = |w: &mut W| -> Res<Vec<bool>> {
        let out = w.ready("window.probe", json!({}), Call::script())?;
        Ok(out["tabs"]
            .as_array()
            .ok_or("no tabs")?
            .iter()
            .map(|t| t["pip"].as_bool().unwrap_or(false))
            .collect())
    };
    assert_eq!(probe(&mut w)?, [false]);
    w.web_event(WebEvent::PipChanged {
        tab: a,
        active: true,
    })?;
    assert_eq!(probe(&mut w)?, [true]);
    w.web_event(WebEvent::PipChanged {
        tab: a,
        active: false,
    })?;
    assert_eq!(probe(&mut w)?, [false]);
    Ok(())
}
