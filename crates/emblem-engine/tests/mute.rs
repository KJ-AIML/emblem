//! Mute Tab (`tab.mute`, #6) through `Engine::execute`, with the real registry and the fakes of
//! `emblem-testkit`: it toggles and tells the web engine once; it is the tab's, so every view made
//! for the tab is muted and a sleeping tab is not woken; a private tab's is never written; and with
//! a web engine that cannot mute nothing changes.

use std::error::Error;
use std::sync::Arc;

use emblem_domain::{BrowserState, Life, Tab};
use emblem_engine::cmds::CANNOT_MUTE;
use emblem_engine::{Call, Capabilities, Engine, EngineError, Outcome, Registry, WebEvent, cmds};
use emblem_primitives::{ErrorCode, SiteUrl, TabId};
use emblem_testkit::{FakeClock, FakeHost, FakeWeb};
use serde_json::{Value, json};

type Res<T> = Result<T, Box<dyn Error>>;

struct W {
    engine: Engine,
    web: FakeWeb,
    host: FakeHost,
}

impl W {
    fn new(mute: bool) -> Res<W> {
        let clock = Arc::new(FakeClock::new(1_000));
        Ok(W {
            engine: Engine::new(
                Registry::build(cmds::all())?,
                BrowserState {
                    world_is_test: true,
                    ..BrowserState::default()
                },
                clock,
            ),
            web: FakeWeb::with_caps(Capabilities {
                mute,
                ..Capabilities::default()
            }),
            host: FakeHost::new(),
        })
    }

    fn run(&mut self, id: &str, params: Value, call: Call) -> Result<Value, EngineError> {
        let done = self
            .engine
            .execute(id, params, call, &mut self.web, &mut self.host)?;
        match done {
            Outcome::Ready(v) => Ok(v),
            Outcome::Pending(r) => Err(EngineError::new(
                ErrorCode::Internal,
                format!("{id} waits on {r:?}"),
            )),
        }
    }

    fn ui(&mut self, id: &str, params: Value) -> Result<Value, EngineError> {
        self.run(id, params, Call::ui())
    }

    fn event(&mut self, event: WebEvent) -> Res<()> {
        self.engine
            .on_web_event(event, &mut self.web, &mut self.host)?;
        Ok(())
    }

    fn open(&mut self, params: Value) -> Res<TabId> {
        let out = self.ui("tab.new", params)?;
        Ok(serde_json::from_value(out["id"].clone())?)
    }

    fn tab(&self, id: TabId) -> Res<&Tab> {
        let st = self.engine.snapshot();
        Ok(st
            .strip_holding(id)
            .and_then(|s| s.get(id))
            .ok_or("no such tab")?)
    }

    /// What the web engine was told since the last look.
    fn told(&mut self) -> Vec<(TabId, bool)> {
        std::mem::take(&mut self.web.muted)
    }
}

#[test]
fn mute_toggles_and_tells_the_web_engine_only_what_changes() -> Res<()> {
    let mut w = W::new(true)?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let b = w.open(json!({ "url": "https://b.example/" }))?;
    assert!(w.told().is_empty(), "a new view is heard as it is");

    // The selected one, and one that is named.
    assert_eq!(w.ui("tab.mute", json!({}))?, json!({ "muted": true }));
    assert_eq!(
        w.ui("tab.mute", json!({ "id": a, "muted": true }))?,
        json!({ "muted": true })
    );
    assert!(w.tab(a)?.muted && w.tab(b)?.muted);
    assert_eq!(w.told(), [(b, true), (a, true)]);
    assert!(w.web.paused.is_empty(), "nothing is paused");

    // What it is already changes nothing.
    w.ui("tab.mute", json!({ "id": a, "muted": true }))?;
    assert!(w.told().is_empty());
    assert_eq!(
        w.ui("tab.mute", json!({ "id": a }))?,
        json!({ "muted": false })
    );
    assert_eq!(w.told(), [(a, false)]);
    assert!(!w.tab(a)?.muted && w.tab(b)?.muted);
    Ok(())
}

#[test]
fn a_muted_tab_stays_muted_through_a_page_sleep_and_a_reopen() -> Res<()> {
    let mut w = W::new(true)?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    w.ui("tab.mute", json!({ "id": a }))?;
    w.event(WebEvent::Committed {
        tab: a,
        url: SiteUrl::parse("https://elsewhere.example/")?,
    })?;
    assert!(w.tab(a)?.muted, "another page in the same tab");

    // Asleep: heard again and muted without waking it, and the web engine has no view to tell.
    let _front = w.open(json!({ "url": "https://b.example/" }))?;
    w.run(
        "tabs.pressureForTest",
        json!({ "level": "critical" }),
        Call::script(),
    )?;
    assert_eq!(w.tab(a)?.life, Life::Sleeping);
    w.told();
    w.ui("tab.mute", json!({ "id": a, "muted": false }))?;
    w.ui("tab.mute", json!({ "id": a, "muted": true }))?;
    assert_eq!(w.tab(a)?.life, Life::Sleeping);
    assert!(w.told().is_empty());

    // Woken: its new view is muted. Closed and reopened: that one too.
    w.ui("tab.select", json!({ "id": a }))?;
    assert_eq!(w.told(), [(a, true)]);
    w.ui("tab.close", json!({ "id": a }))?;
    w.ui("tab.reopen", json!({}))?;
    assert!(w.tab(a)?.muted);
    assert_eq!(w.told(), [(a, true)]);

    // A copy is a tab of its own, and is heard.
    let copy = w.ui("tab.duplicate", json!({ "id": a }))?;
    let copy: TabId = serde_json::from_value(copy["id"].clone())?;
    assert!(!w.tab(copy)?.muted);
    assert!(w.told().is_empty());
    Ok(())
}

/// The sound of a page counts until it stops, not the 30 seconds after it that keep the tab awake.
#[test]
fn a_tab_plays_sound_only_while_it_does() -> Res<()> {
    let mut w = W::new(true)?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    assert!(!w.tab(a)?.plays_sound());
    w.event(WebEvent::Sound {
        tab: a,
        playing: true,
    })?;
    w.ui("tab.mute", json!({ "id": a }))?;
    assert!(w.tab(a)?.plays_sound(), "muted, it plays on");
    w.event(WebEvent::Sound {
        tab: a,
        playing: false,
    })?;
    let tab = w.tab(a)?;
    assert!(!tab.plays_sound() && tab.hold.audio);
    Ok(())
}

#[test]
fn a_private_tabs_mute_is_never_written_and_a_normal_ones_is() -> Res<()> {
    let mut w = W::new(true)?;
    let a = w.open(json!({ "url": "https://public.example/" }))?;
    let p = w.open(json!({ "url": "https://secret.example/", "private": true }))?;
    let written = w.host.persisted.len();
    w.ui("tab.mute", json!({ "id": p }))?;
    assert!(w.tab(p)?.muted);
    assert_eq!(w.host.persisted.len(), written);
    w.ui("tab.mute", json!({ "id": a }))?;
    assert_eq!(w.host.persisted.len(), written + 1);
    let last = format!("{:?}", w.host.persisted.last());
    assert!(last.contains("muted: true"), "{last}");
    Ok(())
}

#[test]
fn mute_refuses_what_is_no_web_page_and_what_the_web_engine_cannot_do() -> Res<()> {
    let refused = |r: Result<Value, EngineError>| match r {
        Ok(v) => Err(format!("expected an error, got {v}")),
        Err(e) => Ok((e.code, e.message)),
    };
    let mut w = W::new(true)?;
    let blank = w.open(json!({}))?;
    let (code, _) = refused(w.ui("tab.mute", json!({ "id": blank })))?;
    assert_eq!(code, ErrorCode::Unavailable);
    w.ui("page.open", json!({ "page": "settings" }))?;
    let (code, _) = refused(w.ui("tab.mute", json!({})))?;
    assert_eq!(code, ErrorCode::Unavailable);
    let (code, _) = refused(w.ui("tab.mute", json!({ "id": 99 })))?;
    assert_eq!(code, ErrorCode::NotFound);

    let mut w = W::new(false)?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let (code, message) = refused(w.ui("tab.mute", json!({ "id": a })))?;
    assert_eq!(
        (code, message.as_str()),
        (ErrorCode::Unavailable, CANNOT_MUTE)
    );
    assert!(!w.tab(a)?.muted && w.told().is_empty());
    Ok(())
}
