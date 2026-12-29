//! Several browser windows (#29), through `Engine::execute` and `Engine::on_web_event` with the real
//! registry and the fakes of `emblem-testkit`: the `window.*` commands, `tab.moveToWindow`, what a
//! page of a window that is not in front may do, the sleeper, and the session of every window.
//!
//! Every step checks R1 over all windows: the tabs that have a web view are the ones the web engine
//! holds one for, and the `Active` ones are exactly the tab each window shows.

use std::error::Error;
use std::sync::Arc;

use emblem_blueprint::{Flags, Settings};
use emblem_domain::{BrowserState, Life, SessionDoc, Space, Spaces, Tab, Windows};
use emblem_engine::agent_access::{AgentGrant, AgentMode};
use emblem_engine::{Call, Effect, Engine, EngineError, Outcome, Registry, WebEvent, cmds};
use emblem_primitives::{ErrorCode, SpaceId, StoreKey, SurfaceId, TabId, WindowId};
use emblem_store::Record;
use emblem_testkit::{FakeClock, FakeHost, FakeWeb};
use serde_json::{Value, json};

type Res<T> = Result<T, Box<dyn Error>>;

const MIN: u64 = 60_000;
const W1: WindowId = WindowId(1);
const W2: WindowId = WindowId(2);

fn sid(n: u64) -> SpaceId {
    SpaceId::from_raw(n)
}

struct W {
    engine: Engine,
    web: FakeWeb,
    host: FakeHost,
    clock: Arc<FakeClock>,
}

/// Who the state is for: the flags of the settings and what the app can do.
#[derive(Clone, Copy)]
struct Setup {
    several: bool,
    host: bool,
    test_world: bool,
}

const ON: Setup = Setup {
    several: true,
    host: true,
    test_world: false,
};

impl W {
    /// Two spaces, Personal (1) and Work (2, signed out), Spaces on.
    fn new(setup: Setup) -> Res<W> {
        let space = |n: u64, name: &str, shares: bool| Space {
            id: sid(n),
            name: name.to_owned(),
            icon: "💼".to_owned(),
            shares_sign_ins: shares,
            agent: false,
            accent: 0,
            new_tab: None,
        };
        let mut state = BrowserState {
            settings: Settings {
                flags: Flags {
                    spaces: true,
                    several_windows: setup.several,
                    split_view: true,
                    ..Flags::default()
                },
                ..Settings::default()
            },
            spaces: Spaces::from_parts(
                vec![space(1, "Personal", true), space(2, "Work", false)],
                SpaceId::FIRST,
            ),
            world_is_test: setup.test_world,
            ..BrowserState::default()
        };
        state.windows.host = setup.host;
        let clock = Arc::new(FakeClock::new(1_000));
        Ok(W {
            engine: Engine::new(Registry::build(cmds::all())?, state, clock.clone()),
            web: FakeWeb::new(),
            host: FakeHost::new(),
            clock,
        })
    }

    /// Window 1 (Personal: `a.test`, `b.test` selected; Work: `w.test`), and nothing else.
    fn one_window() -> Res<W> {
        let mut w = W::new(ON)?;
        w.restore(json!({
            "version": 1,
            "tabs": pages(&["a.test", "b.test"]),
            "selected": 1,
            "spaces": [{ "id": 2, "tabs": pages(&["w.test"]), "selected": 0 }],
        }))?;
        Ok(w)
    }

    /// `one_window`, and window 2 in front with `c.test`, `d.test` selected.
    fn two_windows() -> Res<W> {
        let mut w = W::one_window()?;
        w.ui("window.new", json!({}))?;
        for host in ["c.test", "d.test"] {
            w.ui("tab.new", json!({ "url": format!("https://{host}/") }))?;
        }
        // The blank tab the window opened with.
        let blank = w.state().strip.tabs[0].id;
        w.ui("tab.close", json!({ "id": blank }))?;
        assert_eq!(w.hosts(W2), ["c.test", "d.test"]);
        Ok(w)
    }

    fn state(&self) -> &BrowserState {
        self.engine.snapshot()
    }

    fn windows(&self) -> &Windows {
        &self.state().windows
    }

    fn exec(&mut self, id: &str, params: Value, call: Call) -> Result<Value, EngineError> {
        let out = self
            .engine
            .execute(id, params, call, &mut self.web, &mut self.host);
        self.all_agree()?;
        match out? {
            Outcome::Ready(v) => Ok(v),
            Outcome::Pending(r) => Ok(json!({ "pending": r.0 })),
        }
    }

    fn ui(&mut self, id: &str, params: Value) -> Result<Value, EngineError> {
        self.exec(id, params, Call::ui())
    }

    fn script(&mut self, id: &str, params: Value) -> Result<Value, EngineError> {
        self.exec(id, params, Call::script())
    }

    fn restore(&mut self, doc: Value) -> Result<Value, EngineError> {
        self.exec("session.restore", json!({ "doc": doc }), Call::internal())
    }

    fn web_event(&mut self, e: WebEvent) -> Result<(), EngineError> {
        let out = self.engine.on_web_event(e, &mut self.web, &mut self.host);
        self.all_agree()?;
        out
    }

    /// R1 over every window, and the engine never leaves itself working for another one.
    fn all_agree(&self) -> Result<(), EngineError> {
        let st = self.state();
        let fail = |what: String| Err(EngineError::new(ErrorCode::Internal, what));
        let mut with_view: Vec<TabId> = st
            .tabs_everywhere()
            .filter(|t| t.life.has_view())
            .map(|t| t.id)
            .collect();
        with_view.sort();
        if with_view != self.web.live() || !self.web.overwritten.is_empty() {
            return fail(format!(
                "views disagree: state {with_view:?}, web engine {:?}, made over {:?}",
                self.web.live(),
                self.web.overwritten
            ));
        }
        for t in st.tabs_everywhere().filter(|t| t.life.has_view()) {
            if (t.life == Life::Active) != st.on_screen(t.id) {
                return fail(format!("tab {:?} is {:?}", t.url, t.life));
            }
        }
        if st.windows.current() != st.windows.front() {
            return fail("still working for a window that is not in front".to_owned());
        }
        if !self.engine.last_effect_errors().is_empty() {
            return fail(format!("{:?}", self.engine.last_effect_errors()));
        }
        Ok(())
    }

    /// The hosts of the tabs the window shows, in order (`blank` for none).
    fn hosts(&self, window: WindowId) -> Vec<String> {
        self.state()
            .window_view(window)
            .map(|v| {
                v.strip
                    .tabs
                    .iter()
                    .map(|t| t.host().unwrap_or("blank").to_owned())
                    .collect()
            })
            .unwrap_or_default()
    }

    fn selected(&self, window: WindowId) -> Option<String> {
        let view = self.state().window_view(window)?;
        let tab = view.strip.selected_tab()?;
        Some(tab.host().unwrap_or("blank").to_owned())
    }

    fn tab(&self, host: &str) -> Res<Tab> {
        self.state()
            .tabs_everywhere()
            .find(|t| t.host() == Some(host))
            .cloned()
            .ok_or_else(|| format!("no tab on {host}").into())
    }

    fn id(&self, host: &str) -> Res<TabId> {
        Ok(self.tab(host)?.id)
    }

    fn sessions(&self) -> Vec<SessionDoc> {
        self.host
            .persisted
            .iter()
            .filter_map(|r| match r {
                Record::Session(doc) => Some(doc.clone()),
                _ => None,
            })
            .collect()
    }

    fn last_session(&self) -> Res<SessionDoc> {
        self.sessions()
            .pop()
            .ok_or_else(|| "no session was written".into())
    }
}

fn pages(hosts: &[&str]) -> Value {
    hosts
        .iter()
        .map(|host| json!({ "url": format!("https://{host}/"), "title": host }))
        .collect()
}

fn message<T>(r: Result<T, EngineError>) -> Res<String> {
    match r {
        Ok(_) => Err("the call was accepted".into()),
        Err(e) => Ok(e.message),
    }
}

// ---- opening, focusing, listing ------------------------------------------------------------------

#[test]
fn a_new_window_opens_in_front_with_a_blank_tab_and_the_keyboard_in_the_field() -> Res<()> {
    let mut w = W::one_window()?;
    let before = w.web.applied.len();
    let got = w.ui("window.new", json!({}))?;
    assert_eq!(got["window"], 2);
    assert_eq!(w.windows().front(), W2);
    assert_eq!(w.hosts(W2), ["blank"]);
    assert_eq!(w.hosts(W1), ["a.test", "b.test"], "the first keeps its own");
    assert_eq!(
        w.web.applied[before..],
        [
            Effect::OpenWindow {
                id: W2,
                frame: None
            },
            Effect::FocusField
        ],
        "a blank tab makes no web view"
    );
    // A tab opened now is the new window's, and ⌘W closes there.
    w.ui("tab.new", json!({ "url": "https://c.test/" }))?;
    assert_eq!(w.hosts(W2), ["blank", "c.test"]);
    w.ui("tab.close", json!({}))?;
    assert_eq!((w.hosts(W1).len(), w.hosts(W2).len()), (2, 1));
    Ok(())
}

#[test]
fn off_or_in_an_app_with_one_window_there_is_nothing_to_open() -> Res<()> {
    for setup in [
        Setup {
            several: false,
            ..ON
        },
        Setup { host: false, ..ON },
    ] {
        let mut w = W::new(setup)?;
        w.restore(json!({ "version": 1, "tabs": pages(&["a.test", "b.test"]) }))?;
        for (id, params) in [
            ("window.new", json!({})),
            ("window.reopen", json!({})),
            ("tab.moveToWindow", json!({})),
        ] {
            let got = w.ui(id, params);
            assert_eq!(got.map_err(|e| e.code), Err(ErrorCode::Unavailable), "{id}");
        }
        assert_eq!(w.windows().count(), 1);
    }
    Ok(())
}

#[test]
fn the_ninth_window_is_refused() -> Res<()> {
    let mut w = W::one_window()?;
    for _ in 0..7 {
        w.ui("window.new", json!({}))?;
    }
    let got = w.ui("window.new", json!({}));
    assert_eq!(got.map_err(|e| e.code), Err(ErrorCode::Busy));
    assert_eq!(w.windows().count(), 8);
    Ok(())
}

#[test]
fn going_to_a_window_makes_it_the_one_commands_act_on() -> Res<()> {
    let mut w = W::two_windows()?;
    let before = w.web.applied.len();
    w.ui("window.focus", json!({ "id": 1 }))?;
    assert_eq!(w.windows().front(), W1);
    assert!(w.web.applied[before..].is_empty(), "both stay on screen");
    w.ui("tab.selectIndex", json!({ "index": 1 }))?;
    assert_eq!(w.selected(W1).as_deref(), Some("a.test"));
    assert_eq!(w.selected(W2).as_deref(), Some("d.test"));
    // Space 2 is entered in this window only.
    w.ui("space.enter", json!({ "space": 2 }))?;
    assert_eq!(w.hosts(W1), ["w.test"]);
    assert_eq!(w.hosts(W2), ["c.test", "d.test"]);
    // From a script, the app is asked to raise it.
    w.script("window.focus", json!({ "id": 2 }))?;
    assert_eq!(w.web.applied.last(), Some(&Effect::FocusWindow { id: W2 }));
    let gone = w.ui("window.focus", json!({ "id": 9 }));
    assert_eq!(gone.map_err(|e| e.code), Err(ErrorCode::NotFound));
    Ok(())
}

#[test]
fn a_script_lists_the_windows_and_no_private_tab_of_a_real_world() -> Res<()> {
    let mut w = W::two_windows()?;
    w.ui("tab.newPrivate", json!({}))?;
    let got = w.script("window.list", json!({}))?;
    let list = got["windows"].as_array().ok_or("no list")?;
    assert_eq!(list.len(), 2);
    assert_eq!(
        (&list[0]["id"], &list[0]["front"]),
        (&json!(1), &json!(false))
    );
    assert_eq!(list[0]["tabs"], 3, "its tabs in both spaces");
    assert_eq!(
        (&list[1]["front"], &list[1]["tabs"]),
        (&json!(true), &json!(2))
    );
    assert_eq!(
        list[1]["selected"],
        Value::Null,
        "the private one is selected"
    );
    Ok(())
}

// ---- a page of a window that is not in front -------------------------------------------------------

#[test]
fn what_a_page_behind_reports_is_about_its_own_window() -> Res<()> {
    let mut w = W::two_windows()?;
    let b = w.id("b.test")?;
    w.web_event(WebEvent::Title {
        tab: b,
        title: "Bee".to_owned(),
    })?;
    assert_eq!(w.tab("b.test")?.title, "Bee");
    // Its page dies: on screen in its window, it is loaded again there.
    let before = w.web.applied.len();
    w.web_event(WebEvent::ContentCrashed { tab: b })?;
    assert!(
        w.web.applied[before..].contains(&Effect::Reload { tab: b }),
        "{:?}",
        &w.web.applied[before..]
    );
    assert_eq!(w.tab("b.test")?.life, Life::Active);
    assert_eq!(w.windows().front(), W2);
    assert_eq!(w.selected(W2).as_deref(), Some("d.test"));
    Ok(())
}

#[test]
fn a_window_a_page_behind_opens_is_a_tab_beside_it_and_closing_it_goes_back() -> Res<()> {
    let mut w = W::two_windows()?;
    let b = w.id("b.test")?;
    w.web.open_pending(SurfaceId(900));
    w.web_event(WebEvent::Opened {
        opener: b,
        surface: Some(SurfaceId(900)),
        url: Some(emblem_primitives::SiteUrl::parse("https://child.test/")?),
        gesture: true,
        background: false,
    })?;
    assert_eq!(w.hosts(W1), ["a.test", "b.test", "child.test"]);
    assert_eq!(w.selected(W1).as_deref(), Some("child.test"));
    assert_eq!(w.hosts(W2), ["c.test", "d.test"]);
    assert_eq!(w.windows().front(), W2, "the person stays where they are");
    let child = w.id("child.test")?;
    w.web_event(WebEvent::CloseRequested { tab: child })?;
    assert_eq!(w.selected(W1).as_deref(), Some("b.test"));
    assert_eq!(w.windows().front(), W2);
    Ok(())
}

#[test]
fn a_command_that_names_a_tab_of_another_window_works_there() -> Res<()> {
    let mut w = W::two_windows()?;
    let (a, b) = (w.id("a.test")?, w.id("b.test")?);
    w.script("tab.select", json!({ "id": a }))?;
    assert_eq!(w.selected(W1).as_deref(), Some("a.test"));
    w.ui("tab.pin", json!({ "id": b, "pinned": true }))?;
    assert_eq!(w.hosts(W1), ["b.test", "a.test"], "a pin of its own window");
    w.ui("tab.close", json!({ "id": a }))?;
    assert_eq!(w.hosts(W1), ["b.test"]);
    assert_eq!(w.selected(W1).as_deref(), Some("b.test"));
    assert_eq!((w.windows().front(), w.hosts(W2).len()), (W2, 2));
    // A download's id is no tab: it is not looked for among them.
    let got = w.ui("download.pause", json!({ "id": b }));
    assert_eq!(got.map_err(|e| e.code), Err(ErrorCode::NotFound));
    Ok(())
}

#[test]
fn a_call_that_fails_for_a_window_behind_leaves_the_front_one_in_front() -> Res<()> {
    let mut w = W::two_windows()?;
    let b = w.id("b.test")?;
    let got = w.ui("tab.navigate", json!({ "id": b, "url": "javascript:1" }));
    assert!(got.is_err());
    assert_eq!(w.windows().front(), W2);
    assert_eq!(w.windows().current(), W2);
    Ok(())
}

// ---- the sleeper ---------------------------------------------------------------------------------

#[test]
fn a_look_from_a_window_behind_that_never_ended_is_ended() -> Res<()> {
    let mut w = W::two_windows()?;
    let front = w.windows().front();
    let shows = w.selected(front);
    let behind = if front == W1 { W2 } else { W1 };
    assert!(!w.engine.look_ends(), "nobody looks");
    assert_eq!(w.engine.look_from(behind), Some(front));
    assert_eq!(w.windows().current(), behind);
    assert!(w.engine.look_ends());
    assert_eq!(w.windows().current(), front);
    assert_eq!(w.selected(front), shows, "nothing else changed");
    w.all_agree()?;
    assert!(!w.engine.look_ends());
    Ok(())
}

#[test]
fn the_page_each_window_shows_stays_awake_and_the_others_sleep() -> Res<()> {
    let mut w = W::two_windows()?;
    let a = w.id("a.test")?;
    w.script("tab.select", json!({ "id": a }))?;
    let b = w.id("b.test")?;
    w.script("tab.select", json!({ "id": b }))?;
    w.clock.advance(20 * MIN);
    w.exec("tabs.tick", json!({}), Call::internal())?;
    for (host, life) in [
        ("a.test", Life::Sleeping),
        ("b.test", Life::Active),
        ("c.test", Life::Sleeping),
        ("d.test", Life::Active),
    ] {
        assert_eq!(w.tab(host)?.life, life, "{host}");
    }
    // Not under any pressure either: it is on screen.
    w.exec(
        "tabs.memoryPressure",
        json!({ "level": "critical" }),
        Call::internal(),
    )?;
    assert_eq!(w.tab("b.test")?.life, Life::Active);
    Ok(())
}

// ---- closing and reopening -------------------------------------------------------------------------

#[test]
fn a_closed_window_takes_its_tabs_and_comes_back_without_the_private_one() -> Res<()> {
    let mut w = W::two_windows()?;
    let c = w.id("c.test")?;
    w.ui("tab.select", json!({ "id": c }))?;
    w.ui(
        "window.setFrame",
        json!({ "id": 2, "frame": { "x": 30, "y": 40, "width": 900, "height": 700 } }),
    )?;
    w.ui(
        "tab.new",
        json!({ "url": "https://secret.test/", "private": true }),
    )?;
    w.ui("window.close", json!({}))?;
    assert_eq!((w.windows().front(), w.windows().count()), (W1, 1));
    assert_eq!(w.web.applied.last(), Some(&Effect::CloseWindow { id: W2 }));
    assert_eq!(
        w.web.live().len(),
        1,
        "only the first window's page is left"
    );
    // ⇧⌘T in the first window does not offer the tabs of the window that went.
    assert!(w.ui("tab.reopen", json!({})).is_err());

    let got = w.ui("window.reopen", json!({}))?;
    assert_eq!(got["window"], 3, "an id is never used twice");
    assert_eq!(w.hosts(WindowId(3)), ["c.test", "d.test"]);
    assert_eq!(
        w.tab("d.test")?.life,
        Life::Record,
        "only the shown tab wakes"
    );
    let frame = w.state().window_view(WindowId(3)).and_then(|v| v.frame);
    assert_eq!(frame.map(|f| (f.x, f.width)), Some((30, 900)));
    assert!(w.ui("window.reopen", json!({})).is_err(), "once");
    // The private tab reached no session.
    let written = serde_json::to_string(&w.sessions())?;
    assert!(!written.contains("secret.test"));
    Ok(())
}

#[test]
fn the_last_window_is_not_closed_by_a_command() -> Res<()> {
    let mut w = W::one_window()?;
    assert_eq!(message(w.ui("window.close", json!({})))?, cmds::LAST_WINDOW);
    assert_eq!(w.hosts(W1).len(), 2);
    Ok(())
}

#[test]
fn a_window_behind_closes_without_moving_the_front_one() -> Res<()> {
    let mut w = W::two_windows()?;
    w.ui("window.close", json!({ "id": 1 }))?;
    assert_eq!((w.windows().front(), w.windows().count()), (W2, 1));
    assert_eq!(w.web.live().len(), 2);
    assert!(w.tab("w.test").is_err(), "its tabs in the other space too");
    // A window that only ever had a blank tab is nothing to bring back.
    w.ui("window.new", json!({}))?;
    w.ui("window.close", json!({}))?;
    let got = w.ui("window.reopen", json!({}))?;
    assert_eq!(got["window"], 4);
    assert_eq!(w.hosts(WindowId(4)), ["a.test", "b.test"]);
    Ok(())
}

// ---- moving a tab ----------------------------------------------------------------------------------

#[test]
fn a_tab_gets_a_window_of_its_own_without_loading_again() -> Res<()> {
    let mut w = W::two_windows()?;
    let d = w.tab("d.test")?;
    let before = w.web.applied.len();
    w.ui("tab.moveToWindow", json!({}))?;
    let w3 = WindowId(3);
    assert_eq!(
        (w.windows().front(), w.hosts(w3)),
        (w3, vec!["d.test".to_owned()])
    );
    assert_eq!(w.selected(W2).as_deref(), Some("c.test"));
    assert_eq!(w.tab("d.test")?.surface, d.surface, "the same live page");
    assert_eq!(
        w.web.applied[before..],
        [Effect::OpenWindow {
            id: w3,
            frame: None
        }],
        "nothing was made, destroyed or loaded"
    );
    // Its only tab stays: that would be the same window again.
    assert!(message(w.ui("tab.moveToWindow", json!({})))?.contains("only tab"));
    // Back to a window that is there: that one comes to the front.
    w.ui("tab.new", json!({}))?;
    w.ui("tab.moveToWindow", json!({ "tab": d.id, "window": 2 }))?;
    assert_eq!(w.hosts(W2), ["c.test", "d.test"]);
    assert_eq!(
        (w.windows().front(), w.selected(W2).as_deref()),
        (W2, Some("d.test"))
    );
    Ok(())
}

#[test]
fn moving_a_sleeping_tab_or_one_of_a_window_behind() -> Res<()> {
    let mut w = W::two_windows()?;
    // `a.test` has not been woken since the restore, and its window is behind.
    let a = w.id("a.test")?;
    w.ui("tab.moveToWindow", json!({ "tab": a }))?;
    assert_eq!(w.hosts(WindowId(3)), ["a.test"]);
    assert_eq!(
        w.tab("a.test")?.life,
        Life::Active,
        "it is what the window shows"
    );
    assert_eq!(w.hosts(W1), ["b.test"]);
    assert_eq!(w.windows().front(), WindowId(3));
    Ok(())
}

#[test]
fn a_tab_does_not_move_to_a_window_in_another_space() -> Res<()> {
    let mut w = W::two_windows()?;
    w.ui("window.focus", json!({ "id": 1 }))?;
    w.ui("space.enter", json!({ "space": 2 }))?;
    let c = w.id("c.test")?;
    let got = w.ui("tab.moveToWindow", json!({ "tab": c, "window": 1 }));
    assert!(message(got)?.contains("another Space"));
    assert_eq!(w.hosts(W2), ["c.test", "d.test"]);
    Ok(())
}

#[test]
fn a_page_of_a_pair_moves_alone_and_the_other_stays_on_screen() -> Res<()> {
    let mut w = W::two_windows()?;
    let (c, d) = (w.id("c.test")?, w.id("d.test")?);
    w.ui("split.open", json!({ "tab": c }))?;
    assert!(w.state().on_screen(c) && w.state().on_screen(d));
    w.ui("tab.moveToWindow", json!({ "tab": d }))?;
    assert_eq!(w.hosts(W2), ["c.test"]);
    assert_eq!(w.tab("c.test")?.life, Life::Active);
    assert!(w.state().strips().all(|s| s.splits.is_empty()));
    Ok(())
}

/// Dragged onto a row of the other window (`to`): it takes that row's place, a pin among the pins, and
/// never comes between the two pages of a pair.
#[test]
fn a_tab_moves_to_a_place_in_the_other_window() -> Res<()> {
    let mut w = W::two_windows()?;
    let (a, b) = (w.id("a.test")?, w.id("b.test")?);
    let to = |w: &mut W, tab, window: u64, to: usize| {
        w.ui(
            "tab.moveToWindow",
            json!({ "tab": tab, "window": window, "to": to }),
        )
    };
    to(&mut w, a, 2, 0)?;
    assert_eq!(w.hosts(W2), ["a.test", "c.test", "d.test"]);
    assert_eq!(
        (w.windows().front(), w.selected(W2).as_deref()),
        (W2, Some("a.test"))
    );
    // Past the end is the end.
    let c = w.id("c.test")?;
    to(&mut w, c, 1, 99)?;
    assert_eq!(w.hosts(W1), ["b.test", "c.test"]);
    // Between the pages of a pair: right after it.
    w.ui("split.open", json!({ "tab": b }))?;
    assert_eq!(w.hosts(W1), ["c.test", "b.test"]);
    to(&mut w, a, 1, 1)?;
    assert_eq!(w.hosts(W1), ["c.test", "b.test", "a.test"]);
    assert!(w.state().strips().any(|s| s.splits.len() == 1));
    // A pin goes among the pins, whatever row it is dropped on.
    w.ui("tab.pin", json!({ "id": a, "pinned": true }))?;
    to(&mut w, a, 2, 5)?;
    assert_eq!(w.hosts(W2), ["a.test", "d.test"]);
    assert!(w.tab("a.test")?.pinned);
    Ok(())
}

/// The last tab of a window dropped on another one: the window it leaves has nothing left to show
/// and closes. Nothing was lost, so there is nothing to reopen.
#[test]
fn a_windows_only_tab_moves_to_another_window_and_its_window_closes() -> Res<()> {
    let mut w = W::two_windows()?;
    let d = w.tab("d.test")?;
    w.ui("tab.moveToWindow", json!({ "tab": d.id }))?;
    let before = w.web.applied.len();
    w.ui("tab.moveToWindow", json!({ "tab": d.id, "window": 2 }))?;
    assert_eq!((w.windows().count(), w.windows().front()), (2, W2));
    assert_eq!(w.hosts(W2), ["c.test", "d.test"]);
    assert_eq!(w.selected(W2).as_deref(), Some("d.test"));
    let now = w.tab("d.test")?;
    assert_eq!((now.surface, now.life), (d.surface, Life::Active));
    assert_eq!(
        w.web.applied[before..],
        [
            Effect::FocusWindow { id: W2 },
            Effect::CloseWindow { id: WindowId(3) }
        ],
        "no page was destroyed"
    );
    assert!(message(w.ui("window.reopen", json!({})))?.contains("no closed window"));
    Ok(())
}

/// The window it leaves has tabs in another Space: it stays, with a blank tab here, as closing the
/// last tab of a Space leaves one.
#[test]
fn a_window_with_tabs_in_another_space_stays_when_its_last_tab_here_leaves() -> Res<()> {
    let mut w = W::two_windows()?;
    for host in ["a.test", "b.test"] {
        let tab = w.id(host)?;
        w.ui("tab.moveToWindow", json!({ "tab": tab, "window": 2 }))?;
    }
    assert_eq!(w.hosts(W2), ["c.test", "d.test", "a.test", "b.test"]);
    assert_eq!((w.windows().count(), w.windows().front()), (2, W2));
    let left = w.state().window_view(W1).ok_or("window 1 is gone")?;
    assert_eq!(left.strip.tabs.len(), 1);
    assert!(left.strip.tabs[0].url.is_none());
    assert_eq!(left.strip.selected, Some(left.strip.tabs[0].id));
    assert!(
        w.tab("w.test").is_ok(),
        "the other space's tab is still there"
    );
    Ok(())
}

/// A pair dragged as one row (`pair`): both pages go, side by side as they were.
#[test]
fn a_pair_moves_to_another_window_whole() -> Res<()> {
    let mut w = W::two_windows()?;
    let (c, d) = (w.id("c.test")?, w.id("d.test")?);
    w.ui("split.open", json!({ "tab": c }))?;
    w.ui("split.resize", json!({ "permille": 300 }))?;
    w.ui("split.rotate", json!({}))?;
    let was = w.state().strip.splits.clone();
    assert_eq!((was.len(), was[0].left), (1, d));
    // They are all the window has: it has no window of its own to go to.
    let got = w.ui("tab.moveToWindow", json!({ "tab": d, "pair": true }));
    assert!(message(got)?.contains("only tabs"));
    w.ui(
        "tab.moveToWindow",
        json!({ "tab": c, "window": 1, "pair": true, "to": 1 }),
    )?;
    assert_eq!(w.hosts(W1), ["a.test", "d.test", "c.test", "b.test"]);
    assert_eq!(w.state().strip.splits, was, "the same share and direction");
    assert!(w.state().on_screen(c) && w.state().on_screen(d));
    assert_eq!((w.windows().count(), w.windows().front()), (1, W1));
    // To a new window, from one that has more.
    w.ui("tab.moveToWindow", json!({ "tab": c, "pair": true }))?;
    assert_eq!(w.hosts(WindowId(3)), ["d.test", "c.test"]);
    assert_eq!(w.state().strip.splits, was);
    assert_eq!(w.hosts(W1), ["a.test", "b.test"]);
    // `pair` for a tab in no pair is the tab.
    let a = w.id("a.test")?;
    w.ui("tab.moveToWindow", json!({ "tab": a, "pair": true }))?;
    assert_eq!(w.hosts(WindowId(4)), ["a.test"]);
    Ok(())
}

// ---- spaces, profiles and settings -------------------------------------------------------------------

#[test]
fn a_space_another_window_shows_is_not_deleted_and_one_it_keeps_tabs_in_is() -> Res<()> {
    let mut w = W::two_windows()?;
    w.ui("window.focus", json!({ "id": 1 }))?;
    w.ui("space.enter", json!({ "space": 2 }))?;
    w.ui("window.focus", json!({ "id": 2 }))?;
    let got = w.ui("space.delete", json!({ "space": 2 }));
    assert!(message(got)?.contains("Another window is in this Space"));
    assert_eq!(w.hosts(W1), ["w.test"]);
    // It leaves the space; its tab there is parked, awake, and goes with the space.
    w.ui("window.focus", json!({ "id": 1 }))?;
    w.ui("space.enter", json!({ "space": 1 }))?;
    w.ui("window.focus", json!({ "id": 2 }))?;
    let got = w.ui("space.delete", json!({ "space": 2 }))?;
    assert_eq!((&got["closed"], &got["erased"]), (&json!(1), &json!(true)));
    assert!(w.tab("w.test").is_err());
    // The store goes after the last view that used it.
    let applied = &w.web.applied;
    let erase = applied
        .iter()
        .position(|e| {
            matches!(
                e,
                Effect::EraseStore {
                    key: StoreKey::Space(..)
                }
            )
        })
        .ok_or("no erase")?;
    assert!(matches!(applied[erase - 1], Effect::DestroyView { .. }));
    Ok(())
}

#[test]
fn what_would_strand_another_window_is_refused_until_it_is_closed() -> Res<()> {
    let mut w = W::two_windows()?;
    for (id, params) in [
        ("profile.new", json!({ "name": "School" })),
        (
            "settings.set",
            json!({ "key": "flags.spaces", "value": false }),
        ),
    ] {
        let got = w.ui(id, params.clone());
        assert_eq!(message(got)?, cmds::CLOSE_OTHER_WINDOWS_FIRST, "{id}");
    }
    w.ui("window.close", json!({}))?;
    w.ui(
        "settings.set",
        json!({ "key": "flags.spaces", "value": false }),
    )?;
    Ok(())
}

// ---- the session ---------------------------------------------------------------------------------

#[test]
fn every_window_comes_back_with_one_page_awake_in_each() -> Res<()> {
    let mut w = W::two_windows()?;
    w.ui("window.focus", json!({ "id": 1 }))?;
    w.ui("window.focus", json!({ "id": 2 }))?;
    let doc = serde_json::to_value(w.last_session()?)?;

    let mut again = W::new(ON)?;
    again.restore(doc.clone())?;
    assert_eq!(again.hosts(W1), ["a.test", "b.test"]);
    assert_eq!(again.hosts(W2), ["c.test", "d.test"]);
    assert_eq!(again.windows().front(), W2);
    assert_eq!(again.web.live().len(), 2, "one per window (R1)");
    let effects: Vec<&Effect> = again
        .web
        .applied
        .iter()
        .filter(|e| matches!(e, Effect::OpenWindow { .. } | Effect::FocusWindow { .. }))
        .collect();
    assert_eq!(
        effects,
        [
            &Effect::OpenWindow {
                id: W2,
                frame: None
            },
            &Effect::FocusWindow { id: W2 }
        ]
    );
    assert_eq!(serde_json::to_value(again.last_session()?)?, doc);
    Ok(())
}

#[test]
fn with_the_flag_off_the_other_windows_wait_in_the_session() -> Res<()> {
    let doc = serde_json::to_value(W::two_windows()?.last_session()?)?;
    let mut off = W::new(Setup {
        several: false,
        ..ON
    })?;
    off.restore(doc.clone())?;
    assert_eq!((off.windows().count(), off.hosts(W1).len()), (1, 2));
    off.ui("tab.new", json!({ "url": "https://new.test/" }))?;
    // Not one session written since the start lost them: a crash at any moment keeps every tab.
    for session in off.sessions() {
        assert_eq!(serde_json::to_value(&session.windows)?, doc["windows"]);
    }
    let mut on = W::new(ON)?;
    on.restore(serde_json::to_value(off.last_session()?)?)?;
    assert_eq!(on.hosts(W2), ["c.test", "d.test"]);
    assert_eq!(on.hosts(W1).len(), 3);
    Ok(())
}

// ---- agents ----------------------------------------------------------------------------------------

#[test]
fn an_agent_sessions_tabs_stay_in_one_window_whichever_is_in_front() -> Res<()> {
    let mut w = W::one_window()?;
    w.ui(
        "settings.set",
        json!({ "key": "agent_access", "value": true }),
    )?;
    let ask = json!({ "client": "claude-code", "version": "2", "mode": "act" });
    let got = w.script("agent.requestSession", ask)?;
    let reply = got["pending"].as_u64().ok_or("not pending")?;
    w.web_event(WebEvent::AgentSessionDecided {
        reply: emblem_primitives::ReplyId(reply),
        approved: Some(AgentMode::Act),
        once: false,
        full: false,
        spaces: Vec::new(),
    })?;
    let agent = || Call::script_for_agent(AgentGrant::approved(1, AgentMode::Act));
    w.exec("tab.new", json!({ "url": "https://one.test/" }), agent())?;
    w.ui("window.new", json!({}))?;
    w.exec("tab.new", json!({ "url": "https://two.test/" }), agent())?;
    let (one, two) = (w.id("one.test")?, w.id("two.test")?);
    assert_eq!(w.state().window_of(one), Some(W1));
    assert_eq!(w.state().window_of(two), Some(W1), "with its other tab");
    // It sees and drives both from there, and the person's window stays in front.
    let seen = w.exec("window.probe", json!({}), agent())?;
    assert_eq!(seen["tabs"].as_array().map(Vec::len), Some(2));
    w.exec(
        "tab.navigate",
        json!({ "id": one, "url": "https://three.test/" }),
        agent(),
    )?;
    assert_eq!(w.windows().front(), W2);
    // The windows are not an agent's to open, close or list.
    for id in ["window.new", "window.close", "window.list"] {
        assert!(w.exec(id, json!({}), agent()).is_err(), "{id}");
    }
    Ok(())
}

/// Every command with a tab among its params is one the engine can place in that tab's window: a
/// param that is a tab id by its schema is found, and a download's or a bookmark's id is not.
#[test]
fn the_engine_knows_which_commands_name_a_tab() -> Res<()> {
    let mut w = W::two_windows()?;
    let b = w.id("b.test")?;
    // One by `id`, one by `tab`, one that may leave it out.
    for (id, params) in [
        ("tab.rename", json!({ "id": b, "name": "Bee" })),
        ("split.open", json!({ "tab": b })),
        ("tab.duplicate", json!({ "id": b })),
    ] {
        let _answer = w.ui(id, params);
        assert_eq!(w.windows().front(), W2, "{id}");
    }
    assert_eq!(w.tab("b.test")?.name.as_deref(), Some("Bee"));
    assert_eq!(
        w.hosts(W2),
        ["c.test", "d.test"],
        "all of it was window 1's"
    );
    assert!(w.hosts(W1).len() > 2, "the copy opened there");
    Ok(())
}
