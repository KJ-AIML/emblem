//! What a page is in the middle of keeps its tab awake (#114): sound, camera and microphone, typed
//! text, a video the page floats itself. Through `Engine::execute` and `Engine::on_web_event`, with
//! the real registry and the fakes of `emblem-testkit`. Each signal both ways: held while it lasts,
//! asleep after it ends. And a web engine without `Capabilities::live_work` is asked nothing.

use std::error::Error;
use std::sync::Arc;

use emblem_blueprint::{Flags, Settings};
use emblem_domain::{BrowserState, InUse, Life, Tab};
use emblem_engine::agent_access::{AgentGrant, AgentMode};
use emblem_engine::{Call, Capabilities, Effect, Engine, Outcome, Registry, WebEvent, cmds};
use emblem_primitives::{ReplyId, SiteUrl, SpaceId, TabId};
use emblem_testkit::{FakeClock, FakeHost, FakeWeb};
use serde_json::{Value, json};

type Res<T> = Result<T, Box<dyn Error>>;

const MIN: u64 = 60_000;

struct W {
    engine: Engine,
    web: FakeWeb,
    host: FakeHost,
    clock: Arc<FakeClock>,
}

impl W {
    fn new(live_work: bool) -> Res<W> {
        let clock = Arc::new(FakeClock::new(1_000));
        let state = BrowserState {
            settings: Settings {
                flags: Flags {
                    spaces: true,
                    split_view: true,
                    ..Flags::default()
                },
                ..Settings::default()
            },
            ..BrowserState::default()
        };
        Ok(W {
            engine: Engine::new(Registry::build(cmds::all())?, state, clock.clone()),
            web: FakeWeb::with_caps(Capabilities {
                live_work,
                ..Capabilities::default()
            }),
            host: FakeHost::new(),
            clock,
        })
    }

    fn run(&mut self, id: &str, params: Value, call: Call) -> Res<Value> {
        let done = self
            .engine
            .execute(id, params, call, &mut self.web, &mut self.host)?;
        match done {
            Outcome::Ready(v) => Ok(v),
            Outcome::Pending(r) => Err(format!("{id} waits on {r:?}").into()),
        }
    }

    fn ui(&mut self, id: &str, params: Value) -> Res<Value> {
        self.run(id, params, Call::ui())
    }

    fn event(&mut self, event: WebEvent) {
        let done = self
            .engine
            .on_web_event(event, &mut self.web, &mut self.host);
        assert!(done.is_ok(), "{done:?}");
    }

    /// A tab with a page, selected.
    fn open(&mut self, url: &str) -> Res<TabId> {
        self.ui("tab.new", json!({ "url": url }))?;
        let id = self.engine.snapshot().strip.selected.ok_or("no tab")?;
        self.event(WebEvent::Committed {
            tab: id,
            url: SiteUrl::parse(url)?,
        });
        Ok(id)
    }

    fn tab(&self, id: TabId) -> Res<&Tab> {
        let st = self.engine.snapshot();
        Ok(st
            .strip_holding(id)
            .and_then(|s| s.get(id))
            .ok_or("no such tab")?)
    }

    /// `ms` later the sleeper runs. Is the tab asleep then?
    fn asleep_after(&mut self, id: TabId, ms: u64) -> Res<bool> {
        self.clock.advance(ms);
        self.run("tabs.tick", json!({}), Call::internal())?;
        Ok(self.tab(id)?.life == Life::Sleeping)
    }

    /// The questions put to `tab`'s page, oldest first.
    fn asks(&self, id: TabId) -> Vec<ReplyId> {
        self.web
            .applied
            .iter()
            .filter_map(|e| match e {
                Effect::AskLiveWork { tab, ask } if *tab == id => Some(*ask),
                _ => None,
            })
            .collect()
    }

    fn answer(&mut self, tab: TabId, text: bool, floats: bool) -> Res<()> {
        let ask = *self.asks(tab).last().ok_or("the page was not asked")?;
        self.event(WebEvent::LiveWork {
            tab,
            ask,
            text,
            floats,
        });
        Ok(())
    }

    /// The last timer asked for.
    fn timer(&self) -> Res<(u64, ReplyId)> {
        Ok(self
            .web
            .applied
            .iter()
            .rev()
            .find_map(|e| match e {
                Effect::Timer { after_ms, reply } => Some((*after_ms, *reply)),
                _ => None,
            })
            .ok_or("no timer")?)
    }

    /// The timer of the sound that stopped fires.
    fn gap_over(&mut self) -> Res<()> {
        let (ms, reply) = self.timer()?;
        self.clock.advance(ms);
        self.event(WebEvent::TimerFired { reply });
        Ok(())
    }
}

/// A tab with a page behind another one, whose page answered that it holds nothing.
fn behind() -> Res<(W, TabId)> {
    let mut w = W::new(true)?;
    let a = w.open("https://a.example/")?;
    w.open("https://b.example/")?;
    w.answer(a, false, false)?;
    Ok((w, a))
}

#[test]
fn a_page_that_holds_nothing_is_asked_once_and_sleeps_on_time() -> Res<()> {
    let (mut w, a) = behind()?;
    assert_eq!(w.asks(a).len(), 1);
    assert!(!w.asleep_after(a, 14 * MIN)?);
    assert!(w.asleep_after(a, MIN)?);
    assert_eq!(w.asks(a).len(), 1, "never asked again while it is behind");
    Ok(())
}

#[test]
fn sound_holds_a_page_and_a_gap_between_two_songs_does_not_let_go() -> Res<()> {
    let (mut w, a) = behind()?;
    w.event(WebEvent::Sound {
        tab: a,
        playing: true,
    });
    assert!(!w.asleep_after(a, 60 * MIN)?, "while it plays");
    w.event(WebEvent::Sound {
        tab: a,
        playing: false,
    });
    assert!(!w.asleep_after(a, 0)?, "in the gap");
    let gap = w.timer()?;
    w.event(WebEvent::Sound {
        tab: a,
        playing: true,
    });
    // The timer of the first gap is not that of the song that plays now.
    w.event(WebEvent::TimerFired { reply: gap.1 });
    assert!(!w.asleep_after(a, 60 * MIN)?, "the next song");
    w.event(WebEvent::Sound {
        tab: a,
        playing: false,
    });
    w.gap_over()?;
    assert!(w.asleep_after(a, 0)?, "after the last song");
    Ok(())
}

#[test]
fn a_capture_holds_a_page_until_it_ends_or_the_page_goes() -> Res<()> {
    let (mut w, a) = behind()?;
    let capture = |on| WebEvent::Capturing { tab: a, on };
    w.event(capture(true));
    assert!(!w.asleep_after(a, 60 * MIN)?, "while it captures");
    w.event(capture(false));
    assert!(w.asleep_after(a, 0)?, "after it stopped");

    let (mut w, a) = behind()?;
    w.event(WebEvent::Capturing { tab: a, on: true });
    assert!(!w.asleep_after(a, 60 * MIN)?);
    w.event(WebEvent::Committed {
        tab: a,
        url: SiteUrl::parse("https://a.example/bye")?,
    });
    assert!(w.asleep_after(a, 0)?, "another document captures nothing");
    Ok(())
}

/// #80: a web engine that says which device is used, and when it ends.
#[test]
fn what_a_page_uses_is_known_and_can_be_stopped() -> Res<()> {
    let camera = InUse {
        camera: true,
        ..InUse::default()
    };
    let (mut w, a) = behind()?;
    w.ui("tab.stopCapture", json!({ "id": a }))?;
    assert_eq!(w.web.capture_stopped, [], "nothing to end");
    w.event(WebEvent::InUse {
        tab: a,
        what: camera,
    });
    assert_eq!(w.tab(a)?.hold.in_use, camera);
    assert!(!w.asleep_after(a, 60 * MIN)?, "while it captures");
    // Also from another space.
    w.ui("space.new", json!({ "name": "Elsewhere" }))?;
    let seen = w.engine.snapshot().capturing_tab().map(|t| t.id);
    assert_eq!(seen, Some(a));
    w.ui("tab.stopCapture", json!({ "id": a }))?;
    assert_eq!(w.web.capture_stopped, [a]);
    // The page's tracks ended: the web engine says so.
    w.event(WebEvent::InUse {
        tab: a,
        what: InUse::default(),
    });
    assert!(w.engine.snapshot().capturing_tab().is_none());
    assert!(!w.tab(a)?.hold.capture);

    let (mut w, a) = behind()?;
    w.event(WebEvent::InUse {
        tab: a,
        what: camera,
    });
    w.event(WebEvent::Committed {
        tab: a,
        url: SiteUrl::parse("https://a.example/bye")?,
    });
    assert_eq!(w.tab(a)?.hold.in_use, InUse::default(), "the page went");
    Ok(())
}

#[test]
fn typed_text_holds_a_page_until_it_is_gone() -> Res<()> {
    let mut w = W::new(true)?;
    let a = w.open("https://a.example/")?;
    let b = w.open("https://b.example/")?;
    w.answer(a, true, false)?;
    assert!(!w.asleep_after(a, 60 * MIN)?, "text that was not sent");
    // Back to it, sent, away again: the page is asked anew.
    w.ui("tab.select", json!({ "id": a }))?;
    w.ui("tab.select", json!({ "id": b }))?;
    assert_eq!(w.asks(a).len(), 2);
    w.answer(a, false, false)?;
    assert!(!w.asleep_after(a, 14 * MIN)?);
    assert!(w.asleep_after(a, MIN)?);
    Ok(())
}

#[test]
fn a_page_that_does_not_answer_is_held() -> Res<()> {
    let mut w = W::new(true)?;
    let a = w.open("https://a.example/")?;
    let b = w.open("https://b.example/")?;
    assert!(!w.asleep_after(a, 24 * 60 * MIN)?);
    // Not even when memory is critical: nobody knows what would be lost.
    w.run(
        "tabs.memoryPressure",
        json!({ "level": "critical" }),
        Call::internal(),
    )?;
    assert_ne!(w.tab(a)?.life, Life::Sleeping);
    // An answer to an older question says nothing of now.
    let old = w.asks(a);
    w.ui("tab.select", json!({ "id": a }))?;
    w.ui("tab.select", json!({ "id": b }))?;
    w.event(WebEvent::LiveWork {
        tab: a,
        ask: old[0],
        text: false,
        floats: false,
    });
    assert!(w.tab(a)?.hold.any());
    w.answer(a, false, false)?;
    assert!(!w.tab(a)?.hold.any());
    Ok(())
}

#[test]
fn another_document_ends_the_question_and_the_text() -> Res<()> {
    let mut w = W::new(true)?;
    let a = w.open("https://a.example/")?;
    w.open("https://b.example/")?;
    let ask = w.asks(a)[0];
    w.event(WebEvent::Committed {
        tab: a,
        url: SiteUrl::parse("https://a.example/next")?,
    });
    assert!(!w.tab(a)?.hold.any(), "the page that was asked is gone");
    w.event(WebEvent::LiveWork {
        tab: a,
        ask,
        text: true,
        floats: true,
    });
    assert!(!w.tab(a)?.hold.any(), "and its answer with it");
    assert!(!w.tab(a)?.pip);
    Ok(())
}

#[test]
fn a_video_the_page_floats_itself_holds_it_until_it_is_back() -> Res<()> {
    let mut w = W::new(true)?;
    let a = w.open("https://a.example/")?;
    w.open("https://b.example/")?;
    w.answer(a, false, true)?;
    assert!(w.tab(a)?.pip);
    assert!(!w.asleep_after(a, 60 * MIN)?, "while it floats");
    w.event(WebEvent::PipChanged {
        tab: a,
        active: false,
    });
    assert!(w.asleep_after(a, 0)?, "after it went back");
    Ok(())
}

/// A pinned tab on screen when its space is left, with `before` told of it first.
fn pin_left(before: impl Fn(&mut W, TabId)) -> Res<(W, TabId)> {
    let mut w = W::new(true)?;
    let pin = w.open("https://music.example/")?;
    w.ui("tab.pin", json!({ "id": pin, "pinned": true }))?;
    before(&mut w, pin);
    w.ui("space.new", json!({ "name": "Elsewhere" }))?;
    assert!(w.engine.snapshot().strip.get(pin).is_none(), "it was left");
    assert_ne!(w.tab(pin)?.life, Life::Sleeping, "it is asked first");
    Ok((w, pin))
}

#[test]
fn a_pin_sleeps_when_its_space_is_left_as_soon_as_it_said_it_holds_nothing() -> Res<()> {
    let (mut w, pin) = pin_left(|_, _| {})?;
    w.answer(pin, false, false)?;
    assert_eq!(w.tab(pin)?.life, Life::Sleeping);
    assert!(
        w.web
            .applied
            .iter()
            .any(|e| matches!(e, Effect::DestroyView { tab, snapshot: true } if *tab == pin))
    );
    Ok(())
}

#[test]
fn a_pin_with_sound_survives_leaving_its_space_and_sleeps_when_the_sound_is_over() -> Res<()> {
    let (mut w, pin) = pin_left(|w, tab| w.event(WebEvent::Sound { tab, playing: true }))?;
    w.answer(pin, false, false)?;
    assert!(!w.asleep_after(pin, 60 * MIN)?, "while it plays");
    w.event(WebEvent::Sound {
        tab: pin,
        playing: false,
    });
    assert_ne!(w.tab(pin)?.life, Life::Sleeping, "in the gap");
    w.gap_over()?;
    assert_eq!(w.tab(pin)?.life, Life::Sleeping, "at once, as a pin does");
    Ok(())
}

#[test]
fn a_pin_with_text_or_a_floating_video_survives_leaving_its_space() -> Res<()> {
    let (mut w, pin) = pin_left(|_, _| {})?;
    w.answer(pin, true, false)?;
    assert!(!w.asleep_after(pin, 60 * MIN)?);

    let (mut w, pin) = pin_left(|_, _| {})?;
    w.answer(pin, false, true)?;
    assert!(!w.asleep_after(pin, 60 * MIN)?);
    w.event(WebEvent::PipChanged {
        tab: pin,
        active: false,
    });
    assert_eq!(w.tab(pin)?.life, Life::Sleeping);
    Ok(())
}

#[test]
fn a_pin_that_was_behind_already_sleeps_at_once() -> Res<()> {
    let mut w = W::new(true)?;
    let pin = w.open("https://a.example/")?;
    w.ui("tab.pin", json!({ "id": pin, "pinned": true }))?;
    w.open("https://b.example/")?;
    w.answer(pin, false, false)?;
    w.ui("space.new", json!({ "name": "Elsewhere" }))?;
    assert_eq!(w.tab(pin)?.life, Life::Sleeping);
    assert_eq!(w.asks(pin).len(), 1);
    Ok(())
}

/// An agent gives a sleeping pin of a space it may use a page (#168): the pin wakes for it. It held
/// nothing before, so nothing ended, and the page is there for the agent's next call.
#[test]
fn a_pin_an_agent_woke_in_a_space_not_shown_stays_awake_for_it() -> Res<()> {
    let (mut w, pin) = pin_left(|_, _| {})?;
    w.answer(pin, false, false)?;
    assert_eq!(w.tab(pin)?.life, Life::Sleeping);

    w.ui(
        "settings.set",
        json!({ "key": "agent_access", "value": true }),
    )?;
    let asked = w.engine.execute(
        "agent.requestSession",
        json!({
            "client": "test", "version": "1", "mode": "act", "approval": false,
            "peer": { "pid": 42, "path": "/bin/agent", "signing": "none" },
        }),
        Call::script(),
        &mut w.web,
        &mut w.host,
    )?;
    let Outcome::Pending(reply) = asked else {
        return Err("no session was asked for".into());
    };
    w.event(WebEvent::AgentSessionDecided {
        reply,
        approved: Some(AgentMode::Act),
        once: false,
        full: false,
        spaces: vec![SpaceId::FIRST],
    });
    let answer = w.host.replies.iter().find(|(r, _)| *r == reply);
    let session = answer.ok_or("no answer")?.1.clone()?["session"]
        .as_u64()
        .ok_or("no session")?;
    let agent = Call::script_for_agent(AgentGrant::approved(session, AgentMode::Act));
    w.run(
        "tab.navigate",
        json!({ "id": pin, "url": "https://music.example/next" }),
        agent,
    )?;
    assert_eq!(w.tab(pin)?.life, Life::Background, "it woke");
    w.event(WebEvent::Committed {
        tab: pin,
        url: SiteUrl::parse("https://music.example/next")?,
    });
    assert_eq!(w.tab(pin)?.life, Life::Background, "and stays");
    Ok(())
}

#[test]
fn a_pin_moved_off_the_screen_to_another_space_is_asked_first() -> Res<()> {
    let mut w = W::new(true)?;
    let first = w.engine.snapshot().spaces.current();
    w.ui("space.new", json!({ "name": "Two", "sharesSignIns": true }))?;
    let pin = w.open("https://a.example/")?;
    w.ui("tab.pin", json!({ "id": pin, "pinned": true }))?;
    w.ui("tab.moveToSpace", json!({ "tab": pin, "space": first }))?;
    assert_ne!(w.tab(pin)?.life, Life::Sleeping);
    w.answer(pin, false, false)?;
    assert_eq!(w.tab(pin)?.life, Life::Sleeping);
    Ok(())
}

#[test]
fn both_pages_of_a_pair_are_on_screen_and_neither_is_asked() -> Res<()> {
    let mut w = W::new(true)?;
    let a = w.open("https://a.example/")?;
    let b = w.open("https://b.example/")?;
    let asked = w.asks(a).len();
    w.ui("split.join", json!({ "tab": b, "with": a, "side": "left" }))?;
    w.ui("tab.select", json!({ "id": a }))?;
    w.ui("tab.select", json!({ "id": b }))?;
    assert_eq!((w.asks(a).len(), w.asks(b).len()), (asked, 0));
    w.open("https://c.example/")?;
    assert_eq!((w.asks(a).len(), w.asks(b).len()), (asked + 1, 1));
    Ok(())
}

#[test]
fn what_a_page_held_goes_with_its_view() -> Res<()> {
    let (mut w, a) = behind()?;
    w.event(WebEvent::Sound {
        tab: a,
        playing: true,
    });
    w.event(WebEvent::Capturing { tab: a, on: true });
    w.event(WebEvent::ContentCrashed { tab: a });
    assert!(!w.tab(a)?.life.has_view());
    assert!(!w.tab(a)?.hold.any());
    // A report that comes after the view went is late.
    w.event(WebEvent::Sound {
        tab: a,
        playing: true,
    });
    assert!(!w.tab(a)?.hold.any());
    Ok(())
}

/// The Mac until its own signals are in: everything as before.
#[test]
fn without_the_capability_nothing_is_asked_and_pins_sleep_when_left() -> Res<()> {
    let mut w = W::new(false)?;
    let a = w.open("https://a.example/")?;
    let pin = w.open("https://b.example/")?;
    w.ui("tab.pin", json!({ "id": pin, "pinned": true }))?;
    w.ui("space.new", json!({ "name": "Elsewhere" }))?;
    assert_eq!(w.tab(pin)?.life, Life::Sleeping, "at once");
    assert!(w.asks(a).is_empty() && w.asks(pin).is_empty());
    assert!(w.asleep_after(a, 15 * MIN)?);
    Ok(())
}
