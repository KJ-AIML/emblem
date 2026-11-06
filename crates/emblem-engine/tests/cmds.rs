//! The tab, tabs, window and session commands (Task 13), through `Engine::execute` and
//! `Engine::on_web_event` with the registry the app builds (`cmds::all()`) and the fakes of
//! `emblem-testkit`. R1: only the selected tab and `Background` tabs hold web views. R4: the
//! probe hides private tabs outside a test world. R5: at most one automatic reload after a crash.

use std::error::Error;
use std::sync::Arc;

use emblem_domain::{BrowserState, Life, Tab, TabOrigin};
use emblem_engine::{
    Call, Effect, Engine, EngineError, Expect, Outcome, Registry, Surface, WebError, WebEvent, cmds,
};
use emblem_primitives::{ErrorCode, SiteUrl, TabId};
use emblem_store::Record;
use emblem_testkit::{FakeClock, FakeHost, FakeWeb};
use serde_json::{Value, json};

type Res<T> = Result<T, Box<dyn Error>>;

const MIN: u64 = 60_000;
/// `Settings::default().sleep_after_ms`: a Background tab sleeps 15 minutes after its last use.
const SLEEP_AFTER: u64 = 15 * MIN;

/// The engine with the real registry, its fakes and its clock.
struct World {
    engine: Engine,
    web: FakeWeb,
    host: FakeHost,
    clock: Arc<FakeClock>,
}

impl World {
    fn new() -> Res<World> {
        World::with_state(BrowserState::default())
    }

    fn test_world() -> Res<World> {
        World::with_state(BrowserState {
            world_is_test: true,
            kill_for_test: true,
            ..BrowserState::default()
        })
    }

    fn with_state(state: BrowserState) -> Res<World> {
        let clock = Arc::new(FakeClock::new(0));
        let engine = Engine::new(Registry::build(cmds::all())?, state, clock.clone());
        Ok(World {
            engine,
            web: FakeWeb::new(),
            host: FakeHost::new(),
            clock,
        })
    }

    /// Runs a command, then checks that the state tells the truth about the web views
    /// (`views_agree`): every step of every test checks R1.
    fn exec(&mut self, id: &str, params: Value, call: Call) -> Result<Value, EngineError> {
        let out = self
            .engine
            .execute(id, params, call, &mut self.web, &mut self.host);
        self.views_agree()?;
        match out? {
            Outcome::Ready(v) => Ok(v),
            Outcome::Pending(r) => Err(EngineError::new(
                ErrorCode::Internal,
                format!("unexpected Pending({})", r.0),
            )),
        }
    }

    /// The live-view invariant: the tabs the state says have a view are exactly the tabs the
    /// web engine holds a live view for, and no view was ever made over one that was still
    /// there. (An `Internal` error, so a test that expects another code fails too.)
    fn views_agree(&self) -> Result<(), EngineError> {
        let mut in_state = self.with_view();
        in_state.sort();
        let live = self.web.live();
        if in_state != live || !self.web.overwritten.is_empty() {
            return Err(EngineError::new(
                ErrorCode::Internal,
                format!(
                    "views disagree: state {in_state:?}, web engine {live:?}, made over a live view {:?}",
                    self.web.overwritten
                ),
            ));
        }
        Ok(())
    }

    fn ui(&mut self, id: &str, params: Value) -> Result<Value, EngineError> {
        self.exec(id, params, Call::ui())
    }

    fn script(&mut self, id: &str, params: Value) -> Result<Value, EngineError> {
        self.exec(id, params, Call::script())
    }

    fn internal(&mut self, id: &str, params: Value) -> Result<Value, EngineError> {
        self.exec(id, params, Call::internal())
    }

    fn web_event(&mut self, e: WebEvent) -> Result<(), EngineError> {
        let out = self.engine.on_web_event(e, &mut self.web, &mut self.host);
        self.views_agree()?;
        out
    }

    fn crash(&mut self, tab: TabId) -> Result<(), EngineError> {
        self.web_event(WebEvent::ContentCrashed { tab })
    }

    fn reload_spent(&self, id: TabId) -> Res<bool> {
        Ok(self.tab(id)?.reload_spent)
    }

    /// `tab.new` from the window; the id of the new tab.
    fn open(&mut self, params: Value) -> Res<TabId> {
        let out = self.ui("tab.new", params)?;
        Ok(serde_json::from_value(out["id"].clone())?)
    }

    fn state(&self) -> &BrowserState {
        self.engine.snapshot()
    }

    fn tab(&self, id: TabId) -> Res<&Tab> {
        self.state()
            .strip
            .get(id)
            .ok_or_else(|| format!("no tab {}", id.0).into())
    }

    fn life(&self, id: TabId) -> Res<Life> {
        Ok(self.tab(id)?.life)
    }

    fn selected(&self) -> Option<TabId> {
        self.state().strip.selected
    }

    fn ids(&self) -> Vec<u64> {
        self.state().strip.tabs.iter().map(|t| t.id.0).collect()
    }

    /// The tabs that hold a web view, as the state says.
    fn with_view(&self) -> Vec<TabId> {
        self.state()
            .strip
            .tabs
            .iter()
            .filter(|t| t.life.has_view())
            .map(|t| t.id)
            .collect()
    }

    /// How many effects of this kind the web engine got.
    fn count(&self, kind: fn(&Effect) -> bool) -> usize {
        self.web.applied.iter().filter(|e| kind(e)).count()
    }

    /// `session.restore` of a document with these urls (`None` = blank), pins and selection.
    fn restore(
        &mut self,
        tabs: &[(&str, bool)],
        selected: Option<usize>,
    ) -> Result<Value, EngineError> {
        let tabs: Vec<Value> = tabs
            .iter()
            .map(|(url, pinned)| json!({ "url": url, "title": "", "pinned": pinned }))
            .collect();
        let doc = json!({ "version": 1, "tabs": tabs, "selected": selected });
        self.internal("session.restore", json!({ "doc": doc }))
    }
}

fn url(s: &str) -> Res<SiteUrl> {
    Ok(SiteUrl::parse(s)?)
}

fn is_create(e: &Effect) -> bool {
    matches!(e, Effect::CreateView { .. })
}

fn is_reload(e: &Effect) -> bool {
    matches!(e, Effect::Reload { .. })
}

fn is_restore(e: &Effect) -> bool {
    matches!(e, Effect::RestoreView { .. })
}

fn code<T: std::fmt::Debug>(r: Result<T, EngineError>) -> Res<ErrorCode> {
    match r {
        Ok(v) => Err(format!("expected an error, got {v:?}").into()),
        Err(e) => Ok(e.code),
    }
}

/// `n` pages `https://site-<i>.example/`, none pinned.
fn pages(n: usize) -> Vec<String> {
    (1..=n)
        .map(|i| format!("https://site-{i}.example/"))
        .collect()
}

fn unpinned(urls: &[String]) -> Vec<(&str, bool)> {
    urls.iter().map(|u| (u.as_str(), false)).collect()
}

// ---- the brief's tests ------------------------------------------------------------------------

#[test]
fn restore_50_creates_one_view() -> Res<()> {
    let mut w = World::new()?;
    let urls = pages(50);
    w.restore(&unpinned(&urls), Some(9))?;

    let st = w.state();
    assert_eq!(st.strip.tabs.len(), 50);
    let selected = w.selected().ok_or("nothing selected")?;
    // The tenth tab of the document.
    assert_eq!(w.tab(selected)?.url, Some(url("https://site-10.example/")?));
    // R1: one view, for the selected tab; the other 49 are records.
    assert_eq!(w.web.created, [selected]);
    assert_eq!(w.count(is_create), 1);
    assert_eq!(w.with_view(), [selected]);
    assert_eq!(w.life(selected)?, Life::Active);
    let records = st.strip.tabs.iter().filter(|t| t.life == Life::Record);
    assert_eq!(records.count(), 49);
    // The new id generator is past the restored tabs.
    let fresh = w.open(json!({}))?;
    assert_eq!(fresh, TabId(51));
    Ok(())
}

#[test]
fn tick_destroys_views_for_sleeping() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let b = w.open(json!({ "url": "https://b.example/", "background": true }))?;
    assert_eq!(w.life(b)?, Life::Background);

    w.clock.set(SLEEP_AFTER - 1);
    w.internal("tabs.tick", json!({}))?;
    assert!(w.web.destroyed.is_empty(), "too soon");

    w.clock.set(SLEEP_AFTER);
    let out = w.internal("tabs.tick", json!({}))?;
    assert_eq!(out, json!({ "slept": [b.0] }));
    assert_eq!(w.life(b)?, Life::Sleeping);
    assert_eq!(w.tab(b)?.surface, None);
    assert_eq!(
        w.web.applied.last(),
        Some(&Effect::DestroyView {
            tab: b,
            snapshot: true
        })
    );
    assert_eq!(w.web.destroyed, [b]);
    // The selected tab never sleeps.
    assert_eq!(w.life(a)?, Life::Active);
    Ok(())
}

#[test]
fn select_sleeping_restores_view() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let b = w.open(json!({ "url": "https://b.example/", "background": true }))?;
    w.clock.set(SLEEP_AFTER);
    w.internal("tabs.tick", json!({}))?;
    assert_eq!(w.life(b)?, Life::Sleeping);

    w.ui("tab.select", json!({ "id": b.0 }))?;
    assert_eq!(w.web.restored, [b]);
    assert_eq!(w.web.applied.last(), Some(&Effect::RestoreView { tab: b }));
    assert_eq!(
        w.count(is_create),
        2,
        "no new view is made for a sleeping tab"
    );
    assert_eq!(w.life(b)?, Life::Active);
    assert!(w.tab(b)?.surface.is_some());
    assert_eq!(w.life(a)?, Life::Background);
    Ok(())
}

#[test]
fn crash_reloads_once_not_twice() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    assert_eq!(w.life(a)?, Life::Active);

    // On screen: one reload of the view it has; the tab keeps its life and its view.
    w.crash(a)?;
    assert_eq!(w.web.applied.last(), Some(&Effect::Reload { tab: a }));
    assert_eq!(w.count(is_reload), 1);
    assert_eq!(w.life(a)?, Life::Active);
    assert!(w.tab(a)?.surface.is_some());
    assert!(w.reload_spent(a)?);

    // The reloaded page crashes again: no second reload (R5). The view goes and the tab is
    // Crashed, in the state and in the web engine.
    w.crash(a)?;
    assert_eq!(w.count(is_reload), 1);
    assert_eq!(
        w.life(a)?,
        Life::Crashed {
            auto_reloaded: true
        }
    );
    assert_eq!(
        w.web.applied.last(),
        Some(&Effect::DestroyView {
            tab: a,
            snapshot: false
        })
    );
    assert!(w.web.live().is_empty());
    // A late third report changes nothing.
    let applied = w.web.applied.len();
    w.crash(a)?;
    assert_eq!(w.web.applied.len(), applied);
    assert_eq!(w.count(is_reload), 1);
    Ok(())
}

#[test]
fn on_screen_crash_keeps_view_and_reloads() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    w.crash(a)?;
    w.web_event(WebEvent::LoadFinished { tab: a })?;
    assert_eq!(w.life(a)?, Life::Active);
    assert_eq!(w.web.live(), [a]);

    // It is an ordinary tab with a view: history moves work, switching away leaves it in the
    // background, and the tick puts it to sleep.
    w.ui("tab.back", json!({}))?;
    assert_eq!(w.web.applied.last(), Some(&Effect::Back { tab: a }));
    let b = w.open(json!({ "url": "https://b.example/" }))?;
    assert_eq!(w.selected(), Some(b));
    assert_eq!(w.life(a)?, Life::Background);
    w.clock.set(SLEEP_AFTER);
    let out = w.internal("tabs.tick", json!({}))?;
    assert_eq!(out, json!({ "slept": [a.0] }));
    assert_eq!(w.life(a)?, Life::Sleeping);
    assert_eq!(w.web.live(), [b]);
    Ok(())
}

#[test]
fn second_crash_after_reload_destroys_view_and_marks_crashed() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    w.crash(a)?;
    w.web_event(WebEvent::LoadFinished { tab: a })?;
    // Switched away and back: the same view, so the reload is still spent.
    let b = w.open(json!({ "url": "https://b.example/" }))?;
    w.ui("tab.select", json!({ "id": a.0 }))?;
    assert!(w.reload_spent(a)?);
    assert_eq!(w.web.created, [a, b], "no new view for a tab that has one");

    w.crash(a)?;
    assert_eq!(
        w.life(a)?,
        Life::Crashed {
            auto_reloaded: true
        }
    );
    assert_eq!(w.tab(a)?.surface, None);
    assert!(w.web.destroyed.contains(&a));
    assert_eq!(w.web.live(), [b]);
    assert_eq!(w.count(is_reload), 1);
    // A crashed tab is never put to sleep, and has no history to move in.
    w.clock.set(10 * SLEEP_AFTER);
    w.internal("tabs.memoryPressure", json!({ "level": "critical" }))?;
    assert_eq!(
        w.life(a)?,
        Life::Crashed {
            auto_reloaded: true
        }
    );
    assert_eq!(code(w.ui("tab.back", json!({})))?, ErrorCode::Unavailable);
    Ok(())
}

#[test]
fn off_screen_crash_destroys_view() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let b = w.open(json!({ "url": "https://b.example/", "background": true }))?;
    assert_eq!(w.web.live(), [a, b]);
    w.crash(b)?;
    assert_eq!(
        w.life(b)?,
        Life::Crashed {
            auto_reloaded: false
        }
    );
    assert_eq!(
        w.web.applied.last(),
        Some(&Effect::DestroyView {
            tab: b,
            snapshot: false
        })
    );
    assert_eq!(w.count(is_reload), 0);
    assert_eq!(w.web.live(), [a]);
    assert!(!w.reload_spent(b)?);
    Ok(())
}

#[test]
fn reselect_crashed_creates_clean_view() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let b = w.open(json!({ "url": "https://b.example/", "background": true }))?;
    // Off screen: crashed, no view.
    w.crash(b)?;
    w.ui("tab.select", json!({ "id": b.0 }))?;
    assert_eq!(
        w.web.applied.last(),
        Some(&Effect::CreateView {
            tab: b,
            url: Some(url("https://b.example/")?),
            private: false
        })
    );
    assert_eq!(w.life(b)?, Life::Active);
    // On screen, twice: crashed after its reload; back to it later, a clean view again.
    w.crash(b)?;
    w.crash(b)?;
    assert_eq!(
        w.life(b)?,
        Life::Crashed {
            auto_reloaded: true
        }
    );
    w.ui("tab.select", json!({ "id": a.0 }))?;
    w.ui("tab.select", json!({ "id": b.0 }))?;
    assert!(is_create(w.web.applied.last().ok_or("no effect")?));
    assert_eq!(w.life(b)?, Life::Active);
    assert!(!w.reload_spent(b)?);
    assert!(w.web.overwritten.is_empty());
    Ok(())
}

#[test]
fn crash_an_hour_after_reselect_reloads_again() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let b = w.open(json!({ "url": "https://b.example/", "background": true }))?;
    w.crash(a)?;
    w.crash(a)?;
    assert_eq!(w.count(is_reload), 1);
    // The person goes elsewhere and comes back: a new view, and with it a new reload.
    w.ui("tab.select", json!({ "id": b.0 }))?;
    w.ui("tab.select", json!({ "id": a.0 }))?;
    assert!(!w.reload_spent(a)?);
    w.clock.advance(60 * MIN);
    w.crash(a)?;
    assert_eq!(w.count(is_reload), 2);
    assert_eq!(w.life(a)?, Life::Active);
    assert!(w.reload_spent(a)?);
    Ok(())
}

#[test]
fn probe_hides_private_on_real_world() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let p = w.open(json!({ "url": "https://private-marker.example/", "private": true }))?;
    assert_eq!(w.selected(), Some(p));

    let probe = w.script("window.probe", json!({}))?;
    let tabs = probe["tabs"].as_array().ok_or("no tabs")?;
    assert_eq!(tabs.len(), 1);
    assert_eq!(tabs[0]["id"], json!(a.0));
    assert_eq!(tabs[0]["url"], json!("https://a.example/"));
    assert_eq!(tabs[0]["life"], json!("background"));
    assert_eq!(tabs[0]["private"], json!(false));
    // The selected tab is the private one: the probe does not name it either.
    assert_eq!(probe["selected"], Value::Null);
    assert!(!probe.to_string().contains("private-marker"), "{probe}");

    // In a test world the private tab is shown.
    let mut t = World::test_world()?;
    t.open(json!({ "url": "https://a.example/" }))?;
    let p = t.open(json!({ "url": "https://private-marker.example/", "private": true }))?;
    let probe = t.script("window.probe", json!({}))?;
    let tabs = probe["tabs"].as_array().ok_or("no tabs")?;
    assert_eq!(tabs.len(), 2);
    assert_eq!(tabs[1]["private"], json!(true));
    assert_eq!(tabs[1]["life"], json!("active"));
    assert_eq!(probe["selected"], json!(p.0));
    Ok(())
}

#[test]
fn new_tab_creates_view_immediately() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    assert_eq!(
        w.web.applied,
        [Effect::CreateView {
            tab: a,
            url: Some(url("https://a.example/")?),
            private: false
        }]
    );
    assert_eq!(w.selected(), Some(a));
    assert_eq!(w.life(a)?, Life::Active);
    assert!(w.tab(a)?.surface.is_some());
    assert_eq!(w.tab(a)?.origin, TabOrigin::User);

    // A background tab gets its view at once too, and stays off screen.
    let b = w.open(json!({ "background": true }))?;
    assert_eq!(w.web.created, [a, b]);
    assert_eq!(w.life(b)?, Life::Background);
    assert_eq!(w.selected(), Some(a));

    // A private tab's view is private.
    let p = w.open(json!({ "private": true }))?;
    assert_eq!(
        w.web.applied.last(),
        Some(&Effect::CreateView {
            tab: p,
            url: None,
            private: true
        })
    );
    assert!(w.tab(p)?.private);
    // `tab.newPrivate` is the same thing.
    let out = w.ui("tab.newPrivate", json!({}))?;
    let q: TabId = serde_json::from_value(out["id"].clone())?;
    assert!(w.tab(q)?.private);
    assert_eq!(w.selected(), Some(q));
    Ok(())
}

#[test]
fn navigate_strips_click_ids() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    w.ui(
        "tab.navigate",
        json!({ "url": "https://shop.example/p?id=7&gclid=abc&fbclid=x" }),
    )?;
    let clean = url("https://shop.example/p?id=7")?;
    assert_eq!(w.tab(a)?.url, Some(clean.clone()));
    assert_eq!(
        w.web.applied.last(),
        Some(&Effect::Navigate { tab: a, url: clean })
    );
    // A URL that is not one is refused.
    assert_eq!(
        code(w.ui("tab.navigate", json!({ "url": "javascript:alert(1)" })))?,
        ErrorCode::BadParams
    );
    Ok(())
}

#[test]
fn close_selected_selects_neighbour() -> Res<()> {
    // Restored tabs are records: closing the selected one wakes its right-hand neighbour.
    let mut w = World::new()?;
    let urls = pages(3);
    w.restore(&unpinned(&urls), Some(1))?;
    let [one, two, three] = [TabId(1), TabId(2), TabId(3)];
    assert_eq!(w.selected(), Some(two));

    w.ui("tab.close", json!({}))?;
    assert_eq!(w.ids(), [1, 3]);
    assert_eq!(w.selected(), Some(three));
    // The closed tab's view is gone, the neighbour got one.
    assert!(w.web.applied.contains(&Effect::DestroyView {
        tab: two,
        snapshot: false
    }));
    assert_eq!(
        w.web.applied.last(),
        Some(&Effect::CreateView {
            tab: three,
            url: Some(url("https://site-3.example/")?),
            private: false
        })
    );
    assert_eq!(w.life(three)?, Life::Active);
    assert_eq!(w.with_view(), [three]);

    // With nothing on the right, the left-hand neighbour is selected.
    w.ui("tab.close", json!({ "id": three.0 }))?;
    assert_eq!(w.selected(), Some(one));
    assert_eq!(w.life(one)?, Life::Active);
    assert_eq!(w.with_view(), [one]);
    Ok(())
}

#[test]
fn close_selected_restores_a_sleeping_neighbour() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let b = w.open(json!({ "url": "https://b.example/", "background": true }))?;
    w.clock.set(SLEEP_AFTER);
    w.internal("tabs.tick", json!({}))?;
    assert_eq!(w.life(b)?, Life::Sleeping);

    w.ui("tab.close", json!({ "id": a.0 }))?;
    assert_eq!(w.selected(), Some(b));
    assert_eq!(w.web.applied.last(), Some(&Effect::RestoreView { tab: b }));
    assert_eq!(w.life(b)?, Life::Active);
    Ok(())
}

#[test]
fn close_selected_recreates_a_crashed_neighbour() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let b = w.open(json!({ "url": "https://b.example/", "background": true }))?;
    w.web_event(WebEvent::ContentCrashed { tab: b })?;
    assert_eq!(
        w.life(b)?,
        Life::Crashed {
            auto_reloaded: false
        }
    );

    w.ui("tab.close", json!({ "id": a.0 }))?;
    assert_eq!(w.selected(), Some(b));
    assert_eq!(
        w.web.applied.last(),
        Some(&Effect::CreateView {
            tab: b,
            url: Some(url("https://b.example/")?),
            private: false
        })
    );
    assert_eq!(w.life(b)?, Life::Active);
    Ok(())
}

// ---- the controller's rulings -----------------------------------------------------------------

#[test]
fn background_tab_not_slept_at_next_tick() -> Res<()> {
    let mut w = World::new()?;
    w.open(json!({ "url": "https://a.example/" }))?;
    // Long after the start, a tab is opened in the background: its clock starts now.
    w.clock.set(2 * SLEEP_AFTER);
    let b = w.open(json!({ "url": "https://b.example/", "background": true }))?;
    assert_eq!(w.tab(b)?.last_used.0, 2 * SLEEP_AFTER);

    w.clock.advance(1_000);
    w.internal("tabs.tick", json!({}))?;
    assert_eq!(w.life(b)?, Life::Background);
    assert!(w.web.destroyed.is_empty());

    // Fifteen minutes after it was opened, it sleeps.
    w.clock.set(3 * SLEEP_AFTER);
    w.internal("tabs.tick", json!({}))?;
    assert_eq!(w.life(b)?, Life::Sleeping);
    Ok(())
}

#[test]
fn tick_never_sleeps_selected() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let b = w.open(json!({ "url": "https://b.example/", "background": true }))?;
    // B has been idle long enough, but the person selects it before the tick runs.
    w.clock.set(10 * SLEEP_AFTER);
    w.ui("tab.select", json!({ "id": b.0 }))?;
    w.internal("tabs.tick", json!({}))?;
    assert_eq!(w.life(b)?, Life::Active);
    // A was left just now: it is not idle either.
    assert_eq!(w.life(a)?, Life::Background);
    assert!(w.web.destroyed.is_empty());
    // Even under critical pressure the selected tab keeps its view.
    w.internal("tabs.memoryPressure", json!({ "level": "critical" }))?;
    assert_eq!(w.life(b)?, Life::Active);
    assert_eq!(w.life(a)?, Life::Sleeping);
    Ok(())
}

#[test]
fn memory_pressure_sets_the_pressure_then_ticks() -> Res<()> {
    let mut w = World::new()?;
    w.open(json!({ "url": "https://a.example/" }))?;
    let b = w.open(json!({ "url": "https://b.example/", "background": true }))?;
    let warning_ms = w.state().settings.pressure_warning_ms;
    w.clock.set(warning_ms);
    let out = w.internal("tabs.memoryPressure", json!({ "level": "warning" }))?;
    assert_eq!(out, json!({ "slept": [b.0] }));
    assert_eq!(w.state().pressure, emblem_domain::Pressure::Warning);
    assert_eq!(w.life(b)?, Life::Sleeping);
    // The pressure stays for the next ticks, until it is lifted.
    w.internal("tabs.memoryPressure", json!({ "level": "normal" }))?;
    assert_eq!(w.state().pressure, emblem_domain::Pressure::Normal);
    // Internal only.
    assert_eq!(
        code(w.script("tabs.memoryPressure", json!({ "level": "critical" })))?,
        ErrorCode::SurfaceDenied
    );
    assert_eq!(
        code(w.internal("tabs.memoryPressure", json!({ "level": "panic" })))?,
        ErrorCode::BadParams
    );
    Ok(())
}

#[test]
fn session_restore_bad_doc_is_bad_params() -> Res<()> {
    let mut w = World::new()?;
    for doc in [
        json!("nope"),
        json!([1, 2]),
        json!({ "version": 99, "tabs": [] }),
        Value::Null,
    ] {
        assert_eq!(
            code(w.internal("session.restore", json!({ "doc": doc })))?,
            ErrorCode::BadParams,
            "{doc}"
        );
    }
    assert!(w.state().strip.tabs.is_empty());
    assert!(w.web.applied.is_empty());
    // It is not a command a script or the window may send.
    assert_eq!(
        code(w.script(
            "session.restore",
            json!({ "doc": { "version": 1, "tabs": [] } })
        ))?,
        ErrorCode::SurfaceDenied
    );
    assert_eq!(
        code(w.ui(
            "session.restore",
            json!({ "doc": { "version": 1, "tabs": [] } })
        ))?,
        ErrorCode::SurfaceDenied
    );
    Ok(())
}

#[test]
fn session_restore_selects_first_unpinned_when_none_selected() -> Res<()> {
    let mut w = World::new()?;
    w.restore(
        &[
            ("https://pin.example/", true),
            ("https://first.example/", false),
            ("https://second.example/", false),
        ],
        None,
    )?;
    let sel = w.selected().ok_or("nothing selected")?;
    assert_eq!(w.tab(sel)?.url, Some(url("https://first.example/")?));
    assert_eq!(w.web.created, [sel]);

    // All pinned: the first tab.
    let mut w = World::new()?;
    w.restore(
        &[("https://p1.example/", true), ("https://p2.example/", true)],
        None,
    )?;
    let sel = w.selected().ok_or("nothing selected")?;
    assert_eq!(w.tab(sel)?.url, Some(url("https://p1.example/")?));
    assert_eq!(w.web.created, [sel]);
    Ok(())
}

#[test]
fn session_restore_with_no_tabs_opens_one_blank_tab() -> Res<()> {
    let mut w = World::new()?;
    w.restore(&[], None)?;
    assert_eq!(w.ids(), [1]);
    assert_eq!(w.selected(), Some(TabId(1)));
    assert_eq!(w.tab(TabId(1))?.url, None);
    assert_eq!(
        w.web.applied,
        [Effect::CreateView {
            tab: TabId(1),
            url: None,
            private: false
        }]
    );
    assert_eq!(w.life(TabId(1))?, Life::Active);
    // Once the strip has tabs, a second restore is refused.
    assert_eq!(code(w.restore(&[], None))?, ErrorCode::Unavailable);
    Ok(())
}

#[test]
fn session_restore_keeps_order_pins_and_persists() -> Res<()> {
    let mut w = World::new()?;
    w.restore(
        &[
            ("https://b.example/", false),
            ("https://pin.example/", true),
            ("https://c.example/", false),
        ],
        Some(2),
    )?;
    let urls: Vec<String> = w
        .state()
        .strip
        .tabs
        .iter()
        .filter_map(|t| t.url.as_ref().map(|u| u.as_str().to_owned()))
        .collect();
    assert_eq!(
        urls,
        [
            "https://pin.example/",
            "https://b.example/",
            "https://c.example/"
        ]
    );
    let sel = w.selected().ok_or("nothing selected")?;
    assert_eq!(w.tab(sel)?.url, Some(url("https://c.example/")?));
    // The session reaches the store.
    assert!(matches!(w.host.persisted.last(), Some(Record::Session(_))));
    Ok(())
}

#[test]
fn web_event_committed_and_title_update_the_tab() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    w.web_event(WebEvent::Committed {
        tab: a,
        url: url("https://a.example/next")?,
    })?;
    w.web_event(WebEvent::Title {
        tab: a,
        title: "Next".to_owned(),
    })?;
    assert_eq!(w.tab(a)?.url, Some(url("https://a.example/next")?));
    assert_eq!(w.tab(a)?.title, "Next");
    // Nothing for the web engine to do, and nothing for a tab that is not there.
    let before = w.web.applied.len();
    w.web_event(WebEvent::LoadFinished { tab: a })?;
    w.web_event(WebEvent::Title {
        tab: TabId(99),
        title: "ghost".to_owned(),
    })?;
    w.web_event(WebEvent::ContentCrashed { tab: TabId(99) })?;
    assert_eq!(w.web.applied.len(), before);
    // The command is the engine's own.
    let event = serde_json::to_value(WebEvent::LoadFinished { tab: a })?;
    assert_eq!(
        code(w.script("tab.webEvent", json!({ "event": event })))?,
        ErrorCode::SurfaceDenied
    );
    Ok(())
}

#[test]
fn crash_unselected_waits_for_selection_to_reload() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let b = w.open(json!({ "url": "https://b.example/", "background": true }))?;
    w.web_event(WebEvent::ContentCrashed { tab: b })?;
    assert_eq!(
        w.life(b)?,
        Life::Crashed {
            auto_reloaded: false
        }
    );
    assert_eq!(w.count(is_reload), 0);
    assert_eq!(w.with_view(), [a]);

    // Selected later: the page comes back once.
    w.ui("tab.select", json!({ "id": b.0 }))?;
    assert_eq!(
        w.web.applied.last(),
        Some(&Effect::CreateView {
            tab: b,
            url: Some(url("https://b.example/")?),
            private: false
        })
    );
    assert_eq!(w.life(b)?, Life::Active);
    // And it gets its one automatic reload if it crashes on screen, then no more.
    w.crash(b)?;
    assert_eq!(w.count(is_reload), 1);
    assert_eq!(w.life(b)?, Life::Active);
    w.crash(b)?;
    assert_eq!(w.count(is_reload), 1);
    assert_eq!(
        w.life(b)?,
        Life::Crashed {
            auto_reloaded: true
        }
    );
    Ok(())
}

#[test]
fn test_only_commands_need_a_test_world() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    assert_eq!(
        code(w.script("tab.crashForTest", json!({ "id": a.0 })))?,
        ErrorCode::Unavailable
    );
    assert_eq!(
        code(w.script("tabs.pressureForTest", json!({ "level": "critical" })))?,
        ErrorCode::Unavailable
    );

    // A test world without the kill switch: the pressure works, the crash does not.
    let mut t = World::with_state(BrowserState {
        world_is_test: true,
        ..BrowserState::default()
    })?;
    let a = t.open(json!({ "url": "https://a.example/" }))?;
    assert_eq!(
        code(t.script("tab.crashForTest", json!({ "id": a.0 })))?,
        ErrorCode::Unavailable
    );
    t.script("tabs.pressureForTest", json!({ "level": "warning" }))?;
    assert_eq!(t.state().pressure, emblem_domain::Pressure::Warning);
    Ok(())
}

#[test]
fn crash_for_test_kills_the_content() -> Res<()> {
    let mut w = World::test_world()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    w.script("tab.crashForTest", json!({ "id": a.0 }))?;
    assert_eq!(
        w.web.applied.last(),
        Some(&Effect::KillContentForTest { tab: a })
    );
    assert_eq!(
        code(w.script("tab.crashForTest", json!({ "id": 99 })))?,
        ErrorCode::NotFound
    );
    // From the window it is not there at all.
    assert_eq!(
        code(w.ui("tab.crashForTest", json!({ "id": a.0 })))?,
        ErrorCode::SurfaceDenied
    );
    Ok(())
}

#[test]
fn pressure_for_test_runs_the_memory_pressure_path() -> Res<()> {
    let mut w = World::test_world()?;
    w.open(json!({ "url": "https://a.example/" }))?;
    let b = w.open(json!({ "url": "https://b.example/", "background": true }))?;
    w.clock.advance(1);
    let out = w.script("tabs.pressureForTest", json!({ "level": "critical" }))?;
    assert_eq!(out, json!({ "slept": [b.0] }));
    assert_eq!(w.life(b)?, Life::Sleeping);
    assert_eq!(w.state().pressure, emblem_domain::Pressure::Critical);
    Ok(())
}

#[test]
fn script_new_tab_is_a_bench_tab_and_never_selected() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let out = w.script(
        "tab.new",
        json!({ "url": "https://bench.example/", "background": false }),
    )?;
    let b: TabId = serde_json::from_value(out["id"].clone())?;
    assert_eq!(w.tab(b)?.origin, TabOrigin::Bench);
    assert_eq!(w.selected(), Some(a));
    assert_eq!(w.life(b)?, Life::Background);
    assert!(w.web.created.contains(&b));
    // A bench tab is never in the session.
    let Some(Record::Session(doc)) = w.host.persisted.last() else {
        return Err("no session record".into());
    };
    assert_eq!(doc.tabs.len(), 1);
    // `tab.newPrivate` from a script is a bench tab too.
    let out = w.script("tab.newPrivate", json!({}))?;
    let p: TabId = serde_json::from_value(out["id"].clone())?;
    assert_eq!(w.tab(p)?.origin, TabOrigin::Bench);
    assert!(w.tab(p)?.private);
    assert_eq!(w.selected(), Some(a));
    Ok(())
}

#[test]
fn navigate_without_a_view_updates_the_url_only() -> Res<()> {
    let mut w = World::new()?;
    let urls = pages(2);
    w.restore(&unpinned(&urls), Some(0))?;
    let creates = w.count(is_create);
    // Tab 2 is a record: no view is made for it.
    w.ui(
        "tab.navigate",
        json!({ "id": 2, "url": "https://elsewhere.example/?utm_source=x&fbclid=1" }),
    )?;
    assert_eq!(
        w.tab(TabId(2))?.url,
        Some(url("https://elsewhere.example/?utm_source=x")?)
    );
    assert_eq!(w.count(is_create), creates);
    assert!(
        !w.web
            .applied
            .iter()
            .any(|e| matches!(e, Effect::Navigate { .. }))
    );
    assert_eq!(w.life(TabId(2))?, Life::Record);
    assert_eq!(
        code(w.ui(
            "tab.navigate",
            json!({ "id": 99, "url": "https://a.example/" })
        ))?,
        ErrorCode::NotFound
    );
    Ok(())
}

#[test]
fn navigate_a_selected_tab_without_a_view_creates_it() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    w.web_event(WebEvent::ContentCrashed { tab: a })?;
    w.web_event(WebEvent::ContentCrashed { tab: a })?;
    w.ui("tab.navigate", json!({ "url": "https://b.example/" }))?;
    assert_eq!(
        w.web.applied.last(),
        Some(&Effect::CreateView {
            tab: a,
            url: Some(url("https://b.example/")?),
            private: false
        })
    );
    assert_eq!(w.life(a)?, Life::Active);
    Ok(())
}

#[test]
fn navigate_a_selected_sleeping_tab_restores_it_then_loads() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let b = w.open(json!({ "url": "https://b.example/", "background": true }))?;
    w.clock.set(SLEEP_AFTER);
    w.internal("tabs.tick", json!({}))?;
    // The view the selection asks for is refused: B is selected and still asleep.
    w.web.fail_next = Some(WebError::new("no view now"));
    w.ui("tab.select", json!({ "id": b.0 }))?;
    assert_eq!(w.selected(), Some(b));
    assert_eq!(w.life(b)?, Life::Sleeping);
    let n = w.web.applied.len();
    w.ui("tab.navigate", json!({ "url": "https://c.example/" }))?;
    let c = url("https://c.example/")?;
    assert_eq!(
        w.web.applied.get(n..),
        Some(
            &[
                Effect::RestoreView { tab: b },
                Effect::Navigate { tab: b, url: c }
            ][..]
        )
    );
    assert_eq!(w.life(b)?, Life::Active);
    assert_eq!(w.life(a)?, Life::Background);
    Ok(())
}

#[test]
fn toggle_tabs_position_is_ui_only_and_saves_settings() -> Res<()> {
    let mut w = World::new()?;
    let start = w.state().settings.tabs_position;
    w.ui("window.toggleTabsPosition", json!({}))?;
    let flipped = w.state().settings.tabs_position;
    assert_ne!(flipped, start);
    assert!(
        matches!(w.host.persisted.last(), Some(Record::Settings(s)) if s.tabs_position == flipped)
    );
    w.ui("window.toggleTabsPosition", json!({}))?;
    assert_eq!(w.state().settings.tabs_position, start);
    assert_eq!(
        code(w.script("window.toggleTabsPosition", json!({})))?,
        ErrorCode::SurfaceDenied
    );
    // The probe is for scripts only.
    assert_eq!(
        code(w.ui("window.probe", json!({})))?,
        ErrorCode::SurfaceDenied
    );
    Ok(())
}

#[test]
fn select_index_is_one_based_nine_is_last_zero_is_nothing() -> Res<()> {
    let mut w = World::new()?;
    let urls = pages(12);
    w.restore(&unpinned(&urls), Some(0))?;
    w.ui("tab.selectIndex", json!({ "index": 3 }))?;
    assert_eq!(w.selected(), Some(TabId(3)));
    assert_eq!(w.life(TabId(3))?, Life::Active);
    w.ui("tab.selectIndex", json!({ "index": 9 }))?;
    assert_eq!(w.selected(), Some(TabId(12)));
    let applied = w.web.applied.len();
    w.ui("tab.selectIndex", json!({ "index": 0 }))?;
    assert_eq!(w.selected(), Some(TabId(12)));
    assert_eq!(w.web.applied.len(), applied);
    // Only the tabs that were selected hold views.
    assert_eq!(w.with_view(), [TabId(1), TabId(3), TabId(12)]);
    Ok(())
}

#[test]
fn select_next_and_prev_wrap() -> Res<()> {
    let mut w = World::new()?;
    let urls = pages(3);
    w.restore(&unpinned(&urls), Some(2))?;
    w.ui("tab.selectNext", json!({}))?;
    assert_eq!(w.selected(), Some(TabId(1)));
    w.ui("tab.selectPrev", json!({}))?;
    assert_eq!(w.selected(), Some(TabId(3)));
    w.ui("tab.selectPrev", json!({}))?;
    assert_eq!(w.selected(), Some(TabId(2)));
    assert_eq!(w.life(TabId(2))?, Life::Active);
    // An empty strip: nothing happens.
    let mut e = World::new()?;
    e.ui("tab.selectNext", json!({}))?;
    e.ui("tab.selectPrev", json!({}))?;
    assert!(e.web.applied.is_empty());
    Ok(())
}

#[test]
fn reopen_brings_the_closed_tab_back_where_it_was() -> Res<()> {
    let mut w = World::new()?;
    let urls = pages(3);
    w.restore(&unpinned(&urls), Some(0))?;
    assert_eq!(code(w.ui("tab.reopen", json!({})))?, ErrorCode::Unavailable);
    w.ui("tab.close", json!({ "id": 2 }))?;
    assert_eq!(w.ids(), [1, 3]);
    w.ui("tab.reopen", json!({}))?;
    assert_eq!(w.ids(), [1, 2, 3]);
    assert_eq!(w.selected(), Some(TabId(2)));
    assert_eq!(w.life(TabId(2))?, Life::Active);
    assert_eq!(
        w.web.applied.last(),
        Some(&Effect::CreateView {
            tab: TabId(2),
            url: Some(url("https://site-2.example/")?),
            private: false
        })
    );
    assert!(w.state().strip.closed.is_empty());
    Ok(())
}

#[test]
fn move_and_pin_reorder_the_strip() -> Res<()> {
    let mut w = World::new()?;
    let urls = pages(3);
    w.restore(&unpinned(&urls), Some(0))?;
    w.ui("tab.move", json!({ "id": 1, "to": 2 }))?;
    assert_eq!(w.ids(), [2, 3, 1]);
    w.ui("tab.pin", json!({ "id": 3, "pinned": true }))?;
    assert_eq!(w.ids(), [3, 2, 1]);
    assert!(w.tab(TabId(3))?.pinned);
    w.ui("tab.pin", json!({ "id": 3, "pinned": false }))?;
    assert!(!w.tab(TabId(3))?.pinned);
    assert_eq!(
        code(w.ui("tab.move", json!({ "id": 9, "to": 0 })))?,
        ErrorCode::NotFound
    );
    assert_eq!(
        code(w.ui("tab.pin", json!({ "id": 9, "pinned": true })))?,
        ErrorCode::NotFound
    );
    Ok(())
}

#[test]
fn reload_back_forward_go_to_the_web_engine() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    w.ui("tab.reload", json!({}))?;
    w.ui("tab.back", json!({ "id": a.0 }))?;
    w.ui("tab.forward", json!({}))?;
    let n = w.web.applied.len();
    assert_eq!(
        w.web.applied.get(n - 3..),
        Some(
            &[
                Effect::Reload { tab: a },
                Effect::Back { tab: a },
                Effect::Forward { tab: a }
            ][..]
        )
    );
    assert_eq!(
        code(w.ui("tab.reload", json!({ "id": 42 })))?,
        ErrorCode::NotFound
    );
    // A reload of a crashed tab on screen makes the page again.
    w.web_event(WebEvent::ContentCrashed { tab: a })?;
    w.web_event(WebEvent::ContentCrashed { tab: a })?;
    w.ui("tab.reload", json!({}))?;
    assert!(is_create(w.web.applied.last().ok_or("no effect")?));
    assert_eq!(w.life(a)?, Life::Active);
    Ok(())
}

#[test]
fn closing_a_tab_drops_what_the_web_engine_keeps() -> Res<()> {
    let mut w = World::new()?;
    w.open(json!({ "url": "https://a.example/" }))?;
    let b = w.open(json!({ "url": "https://b.example/", "background": true }))?;
    w.clock.set(SLEEP_AFTER);
    w.internal("tabs.tick", json!({}))?;
    let n = w.web.applied.len();
    w.ui("tab.close", json!({ "id": b.0 }))?;
    assert_eq!(
        w.web.applied.get(n..),
        Some(
            &[Effect::DestroyView {
                tab: b,
                snapshot: false
            }][..]
        )
    );
    assert_eq!(w.count(is_restore), 0);
    // A crashed tab has nothing in the web engine any more: closing it asks for nothing.
    let c = w.open(json!({ "url": "https://c.example/", "background": true }))?;
    w.crash(c)?;
    let n = w.web.applied.len();
    w.ui("tab.close", json!({ "id": c.0 }))?;
    assert_eq!(w.web.applied.len(), n);
    // Closing the last tab leaves an empty strip and no view.
    w.ui("tab.close", json!({}))?;
    assert!(w.state().strip.tabs.is_empty());
    assert_eq!(w.selected(), None);
    assert_eq!(code(w.ui("tab.close", json!({})))?, ErrorCode::NotFound);
    Ok(())
}

// ---- the registry -----------------------------------------------------------------------------

/// The commands Task 13 promises, with the surfaces each one is on.
const EXPECTED: &[(&str, &[Surface])] = &[
    ("tab.new", &[Surface::Ui, Surface::Script]),
    ("tab.newPrivate", &[Surface::Ui, Surface::Script]),
    ("tab.close", &[Surface::Ui, Surface::Script]),
    ("tab.reopen", &[Surface::Ui, Surface::Script]),
    ("tab.select", &[Surface::Ui, Surface::Script]),
    ("tab.selectIndex", &[Surface::Ui, Surface::Script]),
    ("tab.selectNext", &[Surface::Ui, Surface::Script]),
    ("tab.selectPrev", &[Surface::Ui, Surface::Script]),
    ("tab.move", &[Surface::Ui, Surface::Script]),
    ("tab.pin", &[Surface::Ui, Surface::Script]),
    ("tab.navigate", &[Surface::Ui, Surface::Script]),
    ("tab.reload", &[Surface::Ui, Surface::Script]),
    ("tab.back", &[Surface::Ui, Surface::Script]),
    ("tab.forward", &[Surface::Ui, Surface::Script]),
    ("tab.webEvent", &[Surface::Internal]),
    ("tab.crashForTest", &[Surface::Script]),
    ("tabs.tick", &[Surface::Internal]),
    ("tabs.memoryPressure", &[Surface::Internal]),
    ("tabs.pressureForTest", &[Surface::Script]),
    ("window.toggleTabsPosition", &[Surface::Ui]),
    ("window.probe", &[Surface::Script]),
    ("session.restore", &[Surface::Internal]),
];

#[test]
fn the_registry_has_every_command_on_its_surfaces() -> Res<()> {
    let registry = Registry::build(cmds::all())?;
    let all = [Surface::Ui, Surface::Script, Surface::Internal];
    for (id, surfaces) in EXPECTED {
        let spec = registry.get(id).ok_or_else(|| format!("no `{id}`"))?;
        let on: Vec<Surface> = all
            .into_iter()
            .filter(|s| spec.surfaces().contains(*s))
            .collect();
        assert_eq!(on, *surfaces, "{id}");
    }
    assert_eq!(registry.len(), EXPECTED.len());
    let probe = registry.get("window.probe").ok_or("no probe")?;
    assert_eq!(probe.kind(), emblem_engine::Kind::Query);
    Ok(())
}

/// A test world with tabs 1 (selected, Active), 2 and 3 (records), and tab 4 closed, so every
/// example has something to act on. `session.restore` runs on an empty one.
fn example_world(id: &str) -> Res<World> {
    let mut w = World::test_world()?;
    if id.starts_with("session.") {
        return Ok(w);
    }
    let urls = pages(4);
    w.restore(&unpinned(&urls), Some(0))?;
    w.ui("tab.close", json!({ "id": 4 }))?;
    Ok(w)
}

#[test]
fn every_example_runs_as_documented() -> Res<()> {
    let registry = Registry::build(cmds::all())?;
    for spec in registry.iter() {
        let id = spec.id();
        for example in spec.examples() {
            let mut w = example_world(id)?;
            let call = if spec.surfaces().contains(Surface::Script) {
                Call::script()
            } else if spec.surfaces().contains(Surface::Ui) {
                Call::ui()
            } else {
                Call::internal()
            };
            let got = w
                .engine
                .execute(id, example.params.clone(), call, &mut w.web, &mut w.host);
            w.views_agree()?;
            match (example.expect, got) {
                (Expect::Ok, Ok(_)) => {}
                (Expect::Err(want), Err(e)) => assert_eq!(e.code, want, "{id}: {}", example.note),
                (want, got) => {
                    return Err(
                        format!("{id} ({}): want {want:?}, got {got:?}", example.note).into(),
                    );
                }
            }
        }
    }
    Ok(())
}
