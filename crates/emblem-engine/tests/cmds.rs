//! The tab, tabs, window and session commands (Task 13) and the field, history, Shield and page
//! commands (Task 14), through `Engine::execute` and `Engine::on_web_event` with the registry the
//! app builds (`cmds::all()`) and the fakes of `emblem-testkit`. R1: only the selected tab and
//! `Background` tabs hold web views. R2: the field sends nothing. R4: the probe and the
//! suggestions hide private tabs outside a test world, and a private visit is not recorded. R5:
//! at most one automatic reload after a crash, and every wait has a timeout.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::error::Error;
use std::sync::Arc;

use emblem_blueprint::{
    NEWTAB_SCRIM_MAX, NewTabCanvas, NewTabSettings, NewTabShortcut, SIDEBAR_WIDTH_DEFAULT,
    SearchEngine, Settings, TileSource, WallpaperPreset,
};
use emblem_domain::shield::{content_rules_hash, rule_list_id};
use emblem_domain::{
    BrowserState, Capture, DialogAnswer, DialogKind, FindQuery, FindStatus, FindStep, IconKey,
    IconLink, Life, Tab, TabOrigin,
};
use emblem_engine::{
    Call, Effect, Engine, EngineError, Expect, INTERNAL_PAGE_REFUSED, Kind, Outcome, Proof,
    READER_VIEW_REFUSED, Registry, Surface, WebError, WebEvent, cmds,
};
use emblem_primitives::{DialogId, ErrorCode, Millis, ReplyId, SiteUrl, SpaceId, StoreKey, TabId};
use emblem_store::Record;
use emblem_testkit::{FakeClock, FakeHost, FakeWeb, png_1x1};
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
    /// How many of `web.applied` `views_agree` has looked at, and the internal tabs it saw
    /// then: the next check looks only at the effects since.
    checked: Cell<usize>,
    internal_before: RefCell<BTreeSet<TabId>>,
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

    /// A test world whose build has an update feed and a key (the public key from minisign's own
    /// documentation: nobody holds its secret half, and nothing here signs): the updater's examples
    /// run with updates on.
    fn updates_world() -> Res<World> {
        let config = emblem_domain::update::UpdateConfig::new(
            "https://updates.emblem.test/appcast.json",
            "RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3",
            false,
        )?;
        World::with_state(BrowserState {
            world_is_test: true,
            kill_for_test: true,
            update: emblem_domain::update::UpdateRuntime {
                running: emblem_domain::update::Running {
                    version: "0.1.0".to_owned(),
                    build: 1_000,
                    os: emblem_domain::update::OsVersion {
                        major: 15,
                        minor: 2,
                        patch: 0,
                    },
                },
                config,
                ..emblem_domain::update::UpdateRuntime::default()
            },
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
            checked: Cell::new(0),
            internal_before: RefCell::new(BTreeSet::new()),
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
    /// web engine holds a live view for, no view was ever made over one that was still there,
    /// and every tab whose life has a view has a surface while the others have none. (An
    /// `Internal` error, so a test that expects another code fails too.)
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
        // A pending view (a page that opened a window) is no tab's, and every one is answered
        // (adopted or rejected) by the step that heard of it: none is left over, and no tab holds
        // a surface the web engine still has as pending.
        let pending_in_tabs: Vec<TabId> = self
            .state()
            .strip
            .tabs
            .iter()
            .filter(|t| t.surface.is_some_and(|s| self.web.pending.contains(&s)))
            .map(|t| t.id)
            .collect();
        // Every page dialog the web engine holds waits on its tab's queue, in whichever space (or
        // the page waits for ever), and none was answered twice.
        let stranded: Vec<(DialogId, TabId)> = self
            .web
            .dialogs_open
            .iter()
            .filter(|(id, tab)| {
                !self
                    .state()
                    .strip_holding(**tab)
                    .and_then(|strip| strip.get(**tab))
                    .is_some_and(|t| t.dialogs.iter().any(|d| d.id == **id))
            })
            .map(|(id, tab)| (*id, *tab))
            .collect();
        let mut answered: Vec<DialogId> =
            self.web.dialog_answers.iter().map(|(id, _)| *id).collect();
        answered.sort();
        let twice = answered.windows(2).any(|w| w[0] == w[1]);
        if !stranded.is_empty() || twice {
            return Err(EngineError::new(
                ErrorCode::Internal,
                format!(
                    "page dialogs stranded (id, tab) {stranded:?}, or answered twice {:?}",
                    self.web.dialog_answers
                ),
            ));
        }
        if !self.web.pending.is_empty()
            || !self.web.closed_by_page.is_empty()
            || !pending_in_tabs.is_empty()
        {
            return Err(EngineError::new(
                ErrorCode::Internal,
                format!(
                    "pending views left over {:?} (closed by their page {:?}), held by tabs \
                     {pending_in_tabs:?}",
                    self.web.pending, self.web.closed_by_page
                ),
            ));
        }
        // The surface says the same: a tab whose life has a view has one, and the others none.
        let wrong: Vec<(TabId, Life, bool)> = self
            .state()
            .strip
            .tabs
            .iter()
            .filter(|t| t.life.has_view() != t.surface.is_some())
            .map(|t| (t.id, t.life, t.surface.is_some()))
            .collect();
        if !wrong.is_empty() {
            return Err(EngineError::new(
                ErrorCode::Internal,
                format!("surface and life disagree (tab, life, has surface): {wrong:?}"),
            ));
        }
        self.internal_tabs_have_no_view()
    }

    /// `Life::Internal` never has a view (R1): an `emblem://` tab is `Internal` and the other
    /// tabs are not; no web view is made, restored or told to load for a tab that is internal
    /// now, and none is destroyed for a tab that was internal before this step and still is;
    /// and no web view is ever asked to load an `emblem://` URL.
    fn internal_tabs_have_no_view(&self) -> Result<(), EngineError> {
        let internal_now: BTreeSet<TabId> = self
            .state()
            .strip
            .tabs
            .iter()
            .filter(|t| t.life == Life::Internal)
            .map(|t| t.id)
            .collect();
        let misfiled: Vec<TabId> = self
            .state()
            .strip
            .tabs
            .iter()
            .filter(|t| {
                // A reader (`emblem://reader?tab=N`) is a web-view tab: the one `emblem:` URL
                // whose tab is not `Internal`.
                t.url.as_ref().is_some_and(SiteUrl::is_internal)
                    != (t.life == Life::Internal || t.is_reader())
            })
            .map(|t| t.id)
            .collect();
        let before = self.internal_before.replace(internal_now.clone());
        let new = self
            .web
            .applied
            .get(self.checked.get()..)
            .unwrap_or_default();
        self.checked.set(self.web.applied.len());
        let bad: Vec<&Effect> = new
            .iter()
            .filter(|e| match e {
                Effect::CreateView { tab, url, .. } => {
                    internal_now.contains(tab) || url.as_ref().is_some_and(SiteUrl::is_internal)
                }
                Effect::Navigate { tab, url } => internal_now.contains(tab) || url.is_internal(),
                Effect::RestoreView { tab }
                | Effect::Reload { tab }
                | Effect::Back { tab }
                | Effect::Forward { tab } => internal_now.contains(tab),
                Effect::DestroyView { tab, .. } => {
                    before.contains(tab) && internal_now.contains(tab)
                }
                _ => false,
            })
            .collect();
        // The engine's backstop refuses such an effect before the web engine sees it, so the
        // checks above cannot; its refusals must be empty too, or a command regressed.
        let refused: Vec<&EngineError> = self
            .engine
            .last_effect_errors()
            .iter()
            .filter(|e| {
                e.message.starts_with(INTERNAL_PAGE_REFUSED)
                    || e.message.starts_with(READER_VIEW_REFUSED)
            })
            .collect();
        if !refused.is_empty() {
            return Err(EngineError::new(
                ErrorCode::Internal,
                format!("the engine refused a view effect for an internal page: {refused:?}"),
            ));
        }
        if !misfiled.is_empty()
            || !bad.is_empty()
            || self.web.live().iter().any(|t| internal_now.contains(t))
        {
            return Err(EngineError::new(
                ErrorCode::Internal,
                format!(
                    "an internal tab and a web view meet: misfiled {misfiled:?}, effects {bad:?}, live {:?}",
                    self.web.live()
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

    /// A command that answers later: the reply id it returned. The views are checked like for
    /// any other step.
    fn pending(&mut self, id: &str, params: Value, call: Call) -> Result<ReplyId, EngineError> {
        let out = self
            .engine
            .execute(id, params, call, &mut self.web, &mut self.host);
        self.views_agree()?;
        match out? {
            Outcome::Pending(r) => Ok(r),
            Outcome::Ready(v) => Err(EngineError::new(
                ErrorCode::Internal,
                format!("expected Pending, got Ready({v})"),
            )),
        }
    }

    /// What the host was told about `reply`: nothing yet, or one answer (a reply resolves once).
    fn answers(&self, reply: ReplyId) -> Vec<&Result<Value, EngineError>> {
        self.host
            .replies
            .iter()
            .filter(|(r, _)| *r == reply)
            .map(|(_, v)| v)
            .collect()
    }

    fn web_event(&mut self, e: WebEvent) -> Result<(), EngineError> {
        // The real web engine makes a pending view before it reports it.
        if let WebEvent::Opened {
            surface: Some(s), ..
        } = &e
        {
            self.web.open_pending(*s);
        }
        // It keeps a page's dialog before it reports it, and answers what a page held when the
        // page commits a new one or crashes.
        match &e {
            WebEvent::Dialog { tab, id, .. } => self.web.raise_dialog(*tab, *id),
            WebEvent::Committed { tab, .. } | WebEvent::ContentCrashed { tab } => {
                self.web.cancel_dialogs_of(*tab);
            }
            _ => {}
        }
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
            .tabs_everywhere()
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

/// A session's call is use of the tab: it stays awake while the session works, though the person
/// never looks at it. A plain script's calls, and the session's end, leave it to the normal timer.
#[test]
fn a_tab_an_agent_session_works_in_does_not_sleep() -> Res<()> {
    use emblem_engine::agent_access::{AT_WORK_MS, AgentMode};
    let mut w = origin_world()?;
    w.open(json!({ "url": "https://a.example/" }))?;
    let b = w.open(json!({ "url": "https://b.example/", "background": true }))?;
    let c = w.open(json!({ "url": "https://c.example/", "background": true }))?;
    let id = approve(&mut w)?;
    let s = || session(id, AgentMode::Dev);
    // The session reads b long after it was opened, and c not at all.
    w.clock.set(SLEEP_AFTER - 1);
    w.pending("page.text", json!({ "id": b.0 }), s())?;
    w.clock.set(2 * SLEEP_AFTER - 2);
    let out = w.internal("tabs.tick", json!({}))?;
    assert_eq!(out, json!({ "slept": [c.0] }));
    assert_eq!(w.life(b)?, Life::Background);
    // It thinks for longer than the timer: still there.
    w.clock.set(SLEEP_AFTER - 1 + AT_WORK_MS - 1);
    w.internal("tabs.tick", json!({}))?;
    assert_eq!(w.life(b)?, Life::Background);
    // Over: as if the person had left it when the session last worked there.
    w.engine.end_agent_session(
        id,
        emblem_domain::agent_activity::SessionEnd::Stop,
        &mut w.web,
        &mut w.host,
    );
    let out = w.internal("tabs.tick", json!({}))?;
    assert_eq!(out, json!({ "slept": [b.0] }));
    Ok(())
}

/// The person leaves the space: its pins sleep at once, but not the one a session works in.
#[test]
fn a_pin_an_agent_session_works_in_stays_awake_when_its_space_is_left() -> Res<()> {
    use emblem_engine::agent_access::AgentMode;
    let mut w = origin_world()?;
    w.ui(
        "settings.set",
        json!({ "key": "flags.spaces", "value": true }),
    )?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let b = w.open(json!({ "url": "https://b.example/", "background": true }))?;
    w.open(json!({ "url": "https://c.example/" }))?;
    for tab in [a, b] {
        w.ui("tab.pin", json!({ "id": tab.0, "pinned": true }))?;
    }
    let id = approve(&mut w)?;
    w.pending(
        "page.text",
        json!({ "id": b.0 }),
        session(id, AgentMode::Act),
    )?;
    let agents = agent_space_of(&w).ok_or("no Agent Space")?.id;
    w.ui("space.enter", json!({ "space": agents }))?;
    // Both are in the space that was left.
    let life = |tab: TabId| {
        let strip = w.state().strip_holding(tab);
        strip.and_then(|s| s.get(tab)).map(|t| t.life)
    };
    assert_eq!(life(a), Some(Life::Sleeping));
    assert_eq!(life(b), Some(Life::Background));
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
            private: false,
            share_store_with: None,
            store: StoreKey::World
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
fn new_tab_with_an_address_creates_its_view_immediately_and_a_blank_one_does_not() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    assert_eq!(
        w.web.applied,
        [Effect::CreateView {
            tab: a,
            url: Some(url("https://a.example/")?),
            private: false,
            share_store_with: None,
            store: StoreKey::World
        }]
    );
    assert_eq!(w.selected(), Some(a));
    assert_eq!(w.life(a)?, Life::Active);
    assert!(w.tab(a)?.surface.is_some());
    assert_eq!(w.tab(a)?.origin, TabOrigin::User);

    // A background tab with an address gets its view at once too, and stays off screen.
    let b = w.open(json!({ "url": "https://b.example/", "background": true }))?;
    assert_eq!(w.web.created, [a, b]);
    assert_eq!(w.life(b)?, Life::Background);
    assert_eq!(w.selected(), Some(a));

    // A blank tab, the window's or behind, has no view until its first navigation (P6: a dead
    // WKWebView behind the new-tab page costs memory for nothing; `tests/blank_tab.rs`).
    let blank = w.open(json!({}))?;
    let behind = w.open(json!({ "background": true }))?;
    assert_eq!(w.web.created, [a, b]);
    assert_eq!(w.life(blank)?, Life::Record);
    assert_eq!(w.life(behind)?, Life::Record);
    assert_eq!(w.tab(blank)?.surface, None);

    // A private tab's view is private, and made at its first page.
    let p = w.open(json!({ "private": true }))?;
    assert!(w.tab(p)?.private);
    assert_eq!(w.web.created, [a, b]);
    w.ui("tab.navigate", json!({ "url": "https://p.example/" }))?;
    assert_eq!(
        w.web.applied.iter().rfind(|e| is_create(e)),
        Some(&Effect::CreateView {
            tab: p,
            url: Some(url("https://p.example/")?),
            private: true,
            share_store_with: None,
            store: StoreKey::World
        })
    );
    // `tab.newPrivate` is the same thing.
    let out = w.ui("tab.newPrivate", json!({}))?;
    let q: TabId = serde_json::from_value(out["id"].clone())?;
    assert!(w.tab(q)?.private);
    assert_eq!(w.selected(), Some(q));
    assert_eq!(w.life(q)?, Life::Record);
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

/// An address of exactly `len` bytes on a short host: `https://a.example/?q=aaaa...`.
fn address_of(len: usize) -> String {
    let head = "https://a.example/?q=";
    format!("{head}{}", "a".repeat(len - head.len()))
}

/// Whole-branch review WC-2: the web side cancels a navigation to an address over 2 MiB (it never
/// loads), so an address the ENGINE set on the tab would stay in `Tab::url` while the view stays on its
/// old page. The door is the engine's too, with the same limit: the command answers an error and the
/// tab keeps its address.
#[test]
fn an_address_over_two_mib_is_refused_by_the_commands_and_the_tab_keeps_its_address() -> Res<()> {
    const LIMIT: usize = 2 * 1024 * 1024;
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let before = w.tab(a)?.url.clone();
    let applied = w.web.applied.len();
    let records = w.host.persisted.len();
    let long = address_of(LIMIT + 1);
    let accents = format!("https://a.example/?q={}", "é".repeat(500_000));
    assert!(accents.len() < LIMIT);
    // tab.navigate (a script's or the window's), tab.new, field.submit: all refused.
    for (cmd, params) in [
        ("tab.navigate", json!({ "url": long })),
        ("tab.new", json!({ "url": long })),
        ("field.submit", json!({ "text": long })),
        ("field.submit", json!({ "text": "x".repeat(LIMIT + 1) })),
        // Under the limit as text, over it as an address: each `é` is six bytes once percent-encoded.
        ("tab.navigate", json!({ "url": accents.clone() })),
        ("tab.new", json!({ "url": accents })),
    ] {
        let err = w.ui(cmd, params).expect_err(cmd);
        assert_eq!(err.code, ErrorCode::BadParams, "{cmd}");
        assert!(err.message.contains("2 MiB"), "{cmd}: {}", err.message);
    }
    // Nothing changed: the tab has its address, no tab was opened, no effect was applied, nothing was
    // written.
    assert_eq!(w.tab(a)?.url, before);
    assert_eq!(w.ids(), [1]);
    assert_eq!(w.web.applied.len(), applied);
    assert_eq!(w.host.persisted.len(), records);
    // Exactly at the limit is an address like any other.
    let at = address_of(LIMIT);
    w.ui("tab.navigate", json!({ "url": at }))?;
    assert_eq!(
        w.tab(a)?.url.as_ref().map(|u| u.as_str().len()),
        Some(LIMIT)
    );
    assert!(matches!(w.web.applied.last(), Some(Effect::Navigate { tab, .. }) if *tab == a));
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
            private: false,
            share_store_with: None,
            store: StoreKey::World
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
            private: false,
            share_store_with: None,
            store: StoreKey::World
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
fn session_restore_with_no_tabs_opens_one_blank_tab_with_no_view() -> Res<()> {
    let mut w = World::new()?;
    w.restore(&[], None)?;
    assert_eq!(w.ids(), [1]);
    assert_eq!(w.selected(), Some(TabId(1)));
    assert_eq!(w.tab(TabId(1))?.url, None);
    // A blank tab has no view until its first navigation: a launch with nothing to restore costs
    // none (P6).
    assert!(w.web.applied.is_empty());
    assert_eq!(w.life(TabId(1))?, Life::Record);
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
            private: false,
            share_store_with: None,
            store: StoreKey::World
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
fn resize_for_test_is_a_test_world_window_effect() -> Res<()> {
    let mut w = World::test_world()?;
    w.script(
        "window.resizeForTest",
        json!({ "width": 900, "height": 600 }),
    )?;
    assert_eq!(
        w.web.applied.last(),
        Some(&Effect::ResizeWindowForTest {
            width: 900,
            height: 600
        })
    );
    assert_eq!(
        code(w.script(
            "window.resizeForTest",
            json!({ "width": 900, "height": 5000 })
        ))?,
        ErrorCode::BadParams
    );
    // A real world, and the window's own surface, do not have it.
    let mut real = World::new()?;
    assert_eq!(
        code(real.script(
            "window.resizeForTest",
            json!({ "width": 900, "height": 600 })
        ))?,
        ErrorCode::Unavailable
    );
    assert_eq!(
        code(w.ui(
            "window.resizeForTest",
            json!({ "width": 900, "height": 600 })
        ))?,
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

    // In a test world a script may open a private tab, which is a bench tab too (on a real world
    // it may not: `script_new_private_refused_on_real_world`).
    let mut t = World::test_world()?;
    let a = t.open(json!({ "url": "https://a.example/" }))?;
    let out = t.script("tab.newPrivate", json!({}))?;
    let p: TabId = serde_json::from_value(out["id"].clone())?;
    assert_eq!(t.tab(p)?.origin, TabOrigin::Bench);
    assert!(t.tab(p)?.private);
    assert_eq!(t.selected(), Some(a));
    let out = t.script(
        "tab.new",
        json!({ "private": true, "url": "https://p.example/" }),
    )?;
    let q: TabId = serde_json::from_value(out["id"].clone())?;
    assert_eq!(t.tab(q)?.origin, TabOrigin::Bench);
    assert!(t.tab(q)?.private);
    assert_eq!(t.selected(), Some(a));
    Ok(())
}

/// The sentence a script gets for the 65th tab (NET-2).
const SCRIPT_TABS_FULL: &str = "a script may keep at most 64 tabs it opened; close one first";

/// `n` bench tabs opened through the script surface, with `tab.new`.
fn script_tabs(w: &mut World, n: usize) -> Res<Vec<TabId>> {
    (0..n)
        .map(|i| {
            let out = w.script(
                "tab.new",
                json!({ "url": format!("https://s-{i}.example/") }),
            )?;
            Ok(serde_json::from_value(out["id"].clone())?)
        })
        .collect()
}

#[test]
fn a_script_may_keep_at_most_64_tabs_it_opened() -> Res<()> {
    let mut w = World::new()?;
    // The person's own tabs are not counted, however many.
    let mine: Vec<TabId> = (0..3)
        .map(|i| w.open(json!({ "url": format!("https://person-{i}.example/") })))
        .collect::<Res<_>>()?;
    let theirs = script_tabs(&mut w, 64)?;
    assert_eq!(w.with_view().len(), 67);

    // The 65th is `busy`, with one sentence, and opens nothing: no tab, no view.
    let (ids, applied, persisted) = (w.ids(), w.web.applied.len(), w.host.persisted.len());
    let refused = w
        .script("tab.new", json!({ "url": "https://one-too-many.example/" }))
        .err()
        .ok_or("the 65th tab was opened")?;
    assert_eq!(refused.code, ErrorCode::Busy);
    assert_eq!(refused.message, SCRIPT_TABS_FULL);
    assert_eq!(
        (w.ids(), w.web.applied.len(), w.host.persisted.len()),
        (ids.clone(), applied, persisted)
    );
    // The same for a blank tab and for the background flag.
    for params in [json!({}), json!({ "background": true })] {
        assert_eq!(code(w.script("tab.new", params))?, ErrorCode::Busy);
    }
    assert_eq!(w.ids(), ids);

    // The window is never counted or refused, and what it opens does not use a script's place.
    let extra = w.open(json!({ "url": "https://person-3.example/" }))?;
    assert_eq!(w.tab(extra)?.origin, TabOrigin::User);
    assert_eq!(
        code(w.script("tab.new", json!({ "url": "https://x.example/" })))?,
        ErrorCode::Busy
    );
    // Closing a tab the person opened frees nothing for the script.
    w.ui("tab.close", json!({ "id": mine[0].0 }))?;
    assert_eq!(
        code(w.script("tab.new", json!({ "url": "https://x.example/" })))?,
        ErrorCode::Busy
    );

    // Closing one of the script's tabs frees one place, and only one.
    w.script("tab.close", json!({ "id": theirs[10].0 }))?;
    script_tabs(&mut w, 1)?;
    assert_eq!(
        code(w.script("tab.new", json!({ "url": "https://x.example/" })))?,
        ErrorCode::Busy
    );
    // The window may close a script's tab too: that frees a place as well.
    w.ui("tab.close", json!({ "id": theirs[11].0 }))?;
    script_tabs(&mut w, 1)?;
    assert_eq!(
        code(w.script("tab.new", json!({ "url": "https://x.example/" })))?,
        ErrorCode::Busy
    );

    // A closed bench tab is gone for good (never on the closed list): `tab.reopen` brings back
    // only the person's tabs, so it is no way round the cap.
    w.script("tab.close", json!({ "id": theirs[12].0 }))?;
    script_tabs(&mut w, 1)?;
    let back = w.script("tab.reopen", json!({}))?;
    assert_eq!(back["id"], json!(mine[0].0));
    assert_eq!(w.tab(mine[0])?.origin, TabOrigin::User);
    assert_eq!(
        code(w.script("tab.new", json!({ "url": "https://x.example/" })))?,
        ErrorCode::Busy
    );
    Ok(())
}

#[test]
fn a_script_with_no_selected_tab_is_refused_by_field_submit_at_the_cap() -> Res<()> {
    let mut w = World::new()?;
    script_tabs(&mut w, 64)?;
    assert_eq!(w.selected(), None);
    let ids = w.ids();
    assert_eq!(
        code(w.script("field.submit", json!({ "text": "https://a.example/" })))?,
        ErrorCode::Busy
    );
    assert_eq!(w.ids(), ids);
    // The window's own `field.submit` opens a tab of the person's.
    let out = w.ui("field.submit", json!({ "text": "https://a.example/" }))?;
    assert!(w.ids().contains(&out["id"].as_u64().ok_or("no id")?));
    Ok(())
}

#[test]
fn an_internal_page_a_script_opens_takes_no_place() -> Res<()> {
    let mut w = World::new()?;
    script_tabs(&mut w, 64)?;
    // No web view, one tab per page: nothing to cap.
    let out = w.script("tab.new", json!({ "url": "emblem://history" }))?;
    let page: TabId = serde_json::from_value(out["id"].clone())?;
    assert_eq!(w.life(page)?, Life::Internal);
    assert_eq!(
        code(w.script("tab.new", json!({ "url": "https://x.example/" })))?,
        ErrorCode::Busy
    );
    Ok(())
}

#[test]
fn script_new_private_refused_on_real_world() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let applied = w.web.applied.len();
    let persisted = w.host.persisted.len();
    // A script on a real world cannot open a private tab, so it never holds the id of one. The
    // message is the one `field.submit` gives.
    for (id, params) in [
        ("tab.new", json!({ "private": true })),
        (
            "tab.new",
            json!({ "private": true, "url": "https://p.example/", "background": true }),
        ),
        ("tab.newPrivate", json!({})),
        (
            "field.submit",
            json!({ "text": "example.com", "private": true }),
        ),
    ] {
        let e = w.script(id, params).err().ok_or("expected an error")?;
        assert_eq!(e.code, ErrorCode::Unavailable, "{id}");
        assert_eq!(e.message, "private tabs are not scriptable here", "{id}");
    }
    assert_eq!(w.ids(), [a.0]);
    assert_eq!(w.web.applied.len(), applied);
    assert_eq!(w.host.persisted.len(), persisted);
    // A normal tab is as before, and the window may open a private one.
    w.script("tab.new", json!({ "private": false }))?;
    let out = w.ui("tab.newPrivate", json!({}))?;
    let p: TabId = serde_json::from_value(out["id"].clone())?;
    assert!(w.tab(p)?.private);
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

/// #168: a script's `tab.navigate` loads the page now, whatever state the tab off screen is in:
/// nothing else would wake it, and every page tool would refuse it. The selection stays, and the
/// tab sleeps again by the normal rule, counted from now.
#[test]
fn a_scripts_navigate_wakes_a_tab_that_has_no_view() -> Res<()> {
    let page = |id: TabId| -> Res<Effect> {
        Ok(Effect::CreateView {
            tab: id,
            url: Some(url("https://c.example/")?),
            private: false,
            share_store_with: None,
            store: StoreKey::World,
        })
    };
    let go = |id: TabId| json!({ "id": id.0, "url": "https://c.example/" });
    let awake = |w: &mut World, id: TabId, front: TabId, what: &str| -> Res<()> {
        assert_eq!(w.selected(), Some(front), "{what}");
        assert_eq!(w.life(id)?, Life::Background, "{what}");
        assert!(w.tab(id)?.loading, "{what}");
        // The next tick leaves it: it is in use now. It can be waited on and read.
        w.internal("tabs.tick", json!({}))?;
        assert_eq!(w.life(id)?, Life::Background, "{what}");
        w.web_event(WebEvent::LoadFinished { tab: id })?;
        w.script("tab.wait", json!({ "id": id.0, "timeout_ms": 1000 }))?;
        Ok(())
    };

    // Asleep: the page it kept is forgotten, and the new one is the only one that loads.
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let b = w.open(json!({ "url": "https://b.example/", "background": true }))?;
    w.clock.set(SLEEP_AFTER);
    w.internal("tabs.tick", json!({}))?;
    assert_eq!(w.life(b)?, Life::Sleeping);
    let n = w.web.applied.len();
    w.script("tab.navigate", go(b))?;
    let forget = Effect::DestroyView {
        tab: b,
        snapshot: false,
    };
    assert_eq!(w.web.applied.get(n..), Some(&[forget, page(b)?][..]));
    awake(&mut w, b, a, "asleep")?;
    // It sleeps again when its time has come.
    w.clock.set(2 * SLEEP_AFTER);
    w.internal("tabs.tick", json!({}))?;
    assert_eq!(w.life(b)?, Life::Sleeping);

    // Restored and never loaded.
    let mut w = World::new()?;
    w.restore(&unpinned(&pages(2)), Some(0))?;
    let (one, two) = (TabId(1), TabId(2));
    assert_eq!(w.life(two)?, Life::Record);
    w.clock.set(SLEEP_AFTER);
    let n = w.web.applied.len();
    w.script("tab.navigate", go(two))?;
    assert_eq!(w.web.applied.get(n..), Some(&[page(two)?][..]));
    awake(&mut w, two, one, "a record")?;

    // Crashed.
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let b = w.open(json!({ "url": "https://b.example/", "background": true }))?;
    w.web_event(WebEvent::ContentCrashed { tab: b })?;
    assert!(matches!(w.life(b)?, Life::Crashed { .. }));
    w.script("tab.navigate", go(b))?;
    assert_eq!(w.web.applied.last(), Some(&page(b)?));
    awake(&mut w, b, a, "crashed")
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
            private: false,
            share_store_with: None,
            store: StoreKey::World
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
    // Every view the selection asks for is refused (the restore, then the fresh view it falls
    // back to): B is selected and still asleep.
    w.web.refuse = Some(|e| matches!(e, Effect::RestoreView { .. } | Effect::CreateView { .. }));
    w.ui("tab.select", json!({ "id": b.0 }))?;
    w.web.refuse = None;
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

/// Task 17: `tab.navigate` on the selected sleeping tab, and the web engine refuses the restore:
/// the fresh view it falls back to is made at the new URL, and that is the one load (no load of
/// the old page first, no second load of the new one).
#[test]
fn navigate_after_a_refused_restore_loads_only_the_new_page() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let b = w.open(json!({ "url": "https://b.example/", "background": true }))?;
    w.clock.set(SLEEP_AFTER);
    w.internal("tabs.tick", json!({}))?;
    w.web.refuse = Some(|e| matches!(e, Effect::RestoreView { .. } | Effect::CreateView { .. }));
    w.ui("tab.select", json!({ "id": b.0 }))?;
    assert_eq!(w.life(b)?, Life::Sleeping);
    w.web.refuse = Some(|e| matches!(e, Effect::RestoreView { .. }));
    let n = w.web.applied.len();
    w.ui("tab.navigate", json!({ "url": "https://c.example/" }))?;
    let c = url("https://c.example/")?;
    assert_eq!(
        w.web.applied.get(n..),
        Some(
            &[
                Effect::RestoreView { tab: b },
                Effect::CreateView {
                    tab: b,
                    url: Some(c.clone()),
                    private: false,
                    share_store_with: None,
                    store: StoreKey::World,
                }
            ][..]
        )
    );
    assert_eq!(w.life(b)?, Life::Active);
    assert!(w.tab(b)?.loading);
    assert_eq!(w.tab(b)?.url.as_ref(), Some(&c));
    assert_eq!(w.life(a)?, Life::Background);
    // The refusal is still reported, once.
    assert_eq!(w.engine.last_effect_errors().len(), 1);
    Ok(())
}

/// M4: the web engine refuses to restore the selected sleeping tab (it kept nothing, or the
/// view could not be made): the tab is not left selected with no view; it loads its URL in a
/// fresh view instead.
#[test]
fn a_refused_restore_of_the_selected_tab_loads_it_fresh() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let b = w.open(json!({ "url": "https://b.example/", "background": true }))?;
    w.clock.set(SLEEP_AFTER);
    w.internal("tabs.tick", json!({}))?;
    assert_eq!(w.life(b)?, Life::Sleeping);

    w.web.refuse = Some(|e| matches!(e, Effect::RestoreView { .. }));
    let n = w.web.applied.len();
    w.ui("tab.select", json!({ "id": b.0 }))?;
    assert_eq!(
        w.web.applied.get(n..),
        Some(
            &[
                Effect::RestoreView { tab: b },
                Effect::CreateView {
                    tab: b,
                    url: Some(url("https://b.example/")?),
                    private: false,
                    share_store_with: None,
                    store: StoreKey::World,
                }
            ][..]
        )
    );
    assert_eq!(w.selected(), Some(b));
    assert_eq!(w.life(b)?, Life::Active);
    assert!(w.tab(b)?.surface.is_some());
    assert!(w.tab(b)?.loading);
    assert_eq!(w.life(a)?, Life::Background);
    // The refusal is still reported.
    let errors = w.engine.last_effect_errors();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, ErrorCode::WebEngine);

    // A web engine that refuses the fresh view too: no loop, the tab stays asleep.
    w.ui("tab.select", json!({ "id": a.0 }))?;
    w.clock.set(2 * SLEEP_AFTER);
    w.internal("tabs.tick", json!({}))?;
    assert_eq!(w.life(b)?, Life::Sleeping);
    w.web.refuse = Some(|e| matches!(e, Effect::RestoreView { .. } | Effect::CreateView { .. }));
    let n = w.web.applied.len();
    w.ui("tab.select", json!({ "id": b.0 }))?;
    assert_eq!(w.web.applied.len() - n, 2);
    assert_eq!(w.life(b)?, Life::Sleeping);
    assert_eq!(w.engine.last_effect_errors().len(), 2);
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

// ---- the sidebar's fold (window.toggleSidebar, and what brings the sidebar out) ----------------

/// A world whose window has the sidebar folded away (`test`: a test world too).
fn folded_world(test: bool) -> Res<World> {
    World::with_state(BrowserState {
        sidebar_folded: true,
        world_is_test: test,
        ..BrowserState::default()
    })
}

#[test]
fn toggle_sidebar_flips() -> Res<()> {
    let mut w = World::new()?;
    assert!(!w.state().sidebar_folded);
    let written = w.host.persisted.len();
    // The answer is the new `folded`: folded now, then shown again.
    assert_eq!(w.ui("window.toggleSidebar", json!({}))?, json!(true));
    assert!(w.state().sidebar_folded);
    assert_eq!(w.ui("window.toggleSidebar", json!({}))?, json!(false));
    assert!(!w.state().sidebar_folded);
    // Session only: nothing was written, and no setting moved.
    assert_eq!(w.host.persisted.len(), written);
    assert_eq!(w.state().settings, Settings::default());
    Ok(())
}

#[test]
fn toggle_sidebar_is_ui_only() -> Res<()> {
    let mut w = World::new()?;
    assert_eq!(
        code(w.script("window.toggleSidebar", json!({})))?,
        ErrorCode::SurfaceDenied
    );
    assert_eq!(
        code(w.internal("window.toggleSidebar", json!({})))?,
        ErrorCode::SurfaceDenied
    );
    assert!(!w.state().sidebar_folded);
    // Params are `{}`: anything else is refused.
    assert_eq!(
        code(w.ui("window.toggleSidebar", json!({ "folded": true })))?,
        ErrorCode::BadParams
    );
    assert!(!w.state().sidebar_folded);
    Ok(())
}

#[test]
fn focus_field_leaves_a_folded_sidebar_folded() -> Res<()> {
    // P6: the address pill is in the toolbar, which a fold does not hide, so ⌘L with the sidebar
    // folded asks the window for the field and does not bring the sidebar out (it used to: the
    // field lived in the sidebar).
    let mut w = folded_world(false)?;
    let written = w.host.persisted.len();
    w.ui("field.focus", json!({}))?;
    assert!(w.state().sidebar_folded, "⌘L must not unfold the sidebar");
    assert_eq!(w.web.applied, [Effect::FocusField]);
    assert_eq!(w.host.persisted.len(), written, "the fold is never saved");
    // Again: still folded, the field asked for again.
    w.ui("field.focus", json!({}))?;
    assert!(w.state().sidebar_folded);
    // With the sidebar showing, ⌘L leaves it showing.
    let mut w = World::new()?;
    w.ui("field.focus", json!({}))?;
    assert!(!w.state().sidebar_folded);
    assert_eq!(w.web.applied, [Effect::FocusField]);
    // A script cannot focus the field, and cannot fold or unfold anything.
    let mut w = folded_world(true)?;
    assert_eq!(
        code(w.script("field.focus", json!({})))?,
        ErrorCode::SurfaceDenied
    );
    assert!(w.state().sidebar_folded);
    Ok(())
}

#[test]
fn a_blank_tab_from_the_window_asks_for_the_field_and_leaves_a_folded_sidebar_folded() -> Res<()> {
    // ⌘T, the `+` and ⇧⌘N with the sidebar folded: the new tab is blank and the window is asked
    // for the keyboard (the new-tab page's search box or the pill takes it); the sidebar stays
    // folded, because both are in the card (P6).
    for (id, params) in [
        ("tab.new", json!({})),
        ("tab.new", json!({ "private": true })),
        ("tab.newPrivate", json!({})),
    ] {
        let mut w = folded_world(false)?;
        w.ui(id, params.clone())?;
        assert!(w.state().sidebar_folded, "{id} {params}: unfolded");
        assert!(
            w.web.applied.contains(&Effect::FocusField),
            "{id} {params}: the keyboard was not asked for"
        );
    }
    // With the sidebar showing it stays showing, and the keyboard is still asked for.
    let mut w = World::new()?;
    w.ui("tab.new", json!({}))?;
    assert!(!w.state().sidebar_folded);
    assert!(w.web.applied.contains(&Effect::FocusField));
    // Nothing of the fold is written: the only records are the new tab's session.
    assert!(
        w.host
            .persisted
            .iter()
            .all(|r| matches!(r, Record::Session(_))),
        "{:?}",
        w.host.persisted
    );
    Ok(())
}

#[test]
fn a_tab_that_opens_a_page_leaves_a_folded_sidebar_alone() -> Res<()> {
    // The person typed nothing: the page is the point, so the sidebar stays folded and the page
    // keeps the keyboard. A page for the window's own lists, or one opened behind, is the same.
    let mut w = folded_world(false)?;
    for params in [
        json!({ "url": "https://example.com/" }),
        json!({ "url": "https://example.org/", "background": true }),
        json!({ "url": "emblem://history" }),
    ] {
        w.ui("tab.new", params.clone())?;
        assert!(w.state().sidebar_folded, "{params}");
    }
    assert!(!w.web.applied.contains(&Effect::FocusField));
    Ok(())
}

#[test]
fn a_blank_tab_opened_behind_leaves_a_folded_sidebar_alone() -> Res<()> {
    // A tab the window opens in the background is not typed into: the page in front keeps the
    // keyboard, the field is not asked for, and the sidebar stays folded (the blank-tab rule is
    // for a tab that takes the selection).
    for params in [
        json!({ "background": true }),
        json!({ "background": true, "private": true }),
    ] {
        let mut w = folded_world(false)?;
        w.ui("tab.new", params.clone())?;
        assert!(w.state().sidebar_folded, "{params}");
        assert!(!w.web.applied.contains(&Effect::FocusField), "{params}");
        assert_eq!(w.ids().len(), 1, "{params}: the tab was opened");
    }
    Ok(())
}

#[test]
fn tab_new_from_a_script_unfolds_nothing() -> Res<()> {
    // A bench tab is the script's, not the person's: it takes no selection and no keyboard, and
    // the sidebar is the person's too.
    let mut w = folded_world(true)?;
    for (id, params) in [
        ("tab.new", json!({})),
        ("tab.new", json!({ "url": "https://bench.example/" })),
        ("tab.newPrivate", json!({})),
    ] {
        w.script(id, params.clone())?;
        assert!(w.state().sidebar_folded, "{id} {params}");
    }
    assert!(!w.web.applied.contains(&Effect::FocusField));
    Ok(())
}

#[test]
fn restoring_a_session_leaves_the_fold_to_the_launch_rule() -> Res<()> {
    // The fold is not in the session: a restored session starts unfolded, unless `sidebar_hides`
    // is on, and then it starts (and stays) folded.
    for hides in [false, true] {
        let mut settings = Settings::default();
        settings.flags.sidebar_hides = hides;
        let mut w = World::with_state(BrowserState::with_settings(settings))?;
        assert_eq!(w.state().sidebar_folded, hides);
        w.restore(&[("https://a.example/", false)], Some(0))?;
        assert_eq!(w.state().sidebar_folded, hides, "after the restore");
        assert_eq!(w.ids().len(), 1);
    }
    Ok(())
}

// ---- the sidebar's width (window.setSidebarWidth) ---------------------------------------------

/// The width in the last settings record the host was asked to write.
fn written_sidebar_width(w: &World) -> Option<u32> {
    w.host.persisted.iter().rev().find_map(|r| match r {
        Record::Settings(s) => Some(s.sidebar_width),
        _ => None,
    })
}

#[test]
fn set_sidebar_width_clamps_and_saves() -> Res<()> {
    let mut w = World::new()?;
    assert_eq!(w.state().settings.sidebar_width, SIDEBAR_WIDTH_DEFAULT);
    // A width in range is kept and saved, whole settings (`SettingsChanged`), the answer is it.
    assert_eq!(
        w.ui("window.setSidebarWidth", json!({ "width": 300 }))?,
        json!(300)
    );
    assert_eq!(w.state().settings.sidebar_width, 300);
    assert_eq!(written_sidebar_width(&w), Some(300));
    // Too narrow and too wide are pulled to the ends, and that is what is saved and answered.
    for (asked, kept) in [(50, 180), (0, 180), (9999, 420), (u32::MAX, 420)] {
        assert_eq!(
            w.ui("window.setSidebarWidth", json!({ "width": asked }))?,
            json!(kept),
            "{asked}"
        );
        assert_eq!(w.state().settings.sidebar_width, kept, "{asked}");
        assert_eq!(written_sidebar_width(&w), Some(kept), "{asked}");
    }
    // The ends themselves are in range.
    for width in [180, 420] {
        w.ui("window.setSidebarWidth", json!({ "width": width }))?;
        assert_eq!(w.state().settings.sidebar_width, width);
    }
    // One write per change: the width already there writes nothing (a double-click that resets
    // to the default on a sidebar that is that wide).
    w.ui(
        "window.setSidebarWidth",
        json!({ "width": SIDEBAR_WIDTH_DEFAULT }),
    )?;
    let written = w.host.persisted.len();
    w.ui(
        "window.setSidebarWidth",
        json!({ "width": SIDEBAR_WIDTH_DEFAULT }),
    )?;
    assert_eq!(w.host.persisted.len(), written);
    assert_eq!(written_sidebar_width(&w), Some(SIDEBAR_WIDTH_DEFAULT));
    // The old default is only a width now: it is kept and saved like any other in range.
    w.ui("window.setSidebarWidth", json!({ "width": 240 }))?;
    assert_eq!(written_sidebar_width(&w), Some(240));
    w.ui(
        "window.setSidebarWidth",
        json!({ "width": SIDEBAR_WIDTH_DEFAULT }),
    )?;
    // Only the width moved: the rest of the settings are what they were.
    let expected = Settings {
        sidebar_width: SIDEBAR_WIDTH_DEFAULT,
        ..Settings::default()
    };
    assert_eq!(w.state().settings, expected);
    Ok(())
}

#[test]
fn set_sidebar_width_is_ui_only_and_refuses_what_is_no_width() -> Res<()> {
    let mut w = World::new()?;
    assert_eq!(
        code(w.script("window.setSidebarWidth", json!({ "width": 300 })))?,
        ErrorCode::SurfaceDenied
    );
    assert_eq!(
        code(w.internal("window.setSidebarWidth", json!({ "width": 300 })))?,
        ErrorCode::SurfaceDenied
    );
    for params in [
        json!({}),
        json!({ "width": -5 }),
        json!({ "width": 300.5 }),
        json!({ "width": "wide" }),
        json!({ "width": null }),
        json!({ "width": 300, "folded": true }),
    ] {
        assert_eq!(
            code(w.ui("window.setSidebarWidth", params.clone()))?,
            ErrorCode::BadParams,
            "{params}"
        );
    }
    assert_eq!(w.state().settings, Settings::default());
    assert!(w.host.persisted.is_empty());
    // The Settings page's command does not know the width, so it cannot be set past the clamp.
    assert_eq!(
        code(w.ui(
            "settings.set",
            json!({ "key": "sidebar_width", "value": 9999 })
        ))?,
        ErrorCode::BadParams
    );
    assert_eq!(w.state().settings.sidebar_width, SIDEBAR_WIDTH_DEFAULT);
    Ok(())
}

// ---- new-tab customization (window.setNewTab) -------------------------------------------------

fn written_new_tab(w: &World) -> Option<NewTabSettings> {
    w.host.persisted.iter().rev().find_map(|r| match r {
        Record::Settings(s) => Some(s.new_tab.clone()),
        _ => None,
    })
}

#[test]
fn set_new_tab_sanitizes_saves_and_skips_no_op_writes() -> Res<()> {
    let mut w = World::new()?;
    assert_eq!(w.state().settings.new_tab, NewTabSettings::default());

    let asked = NewTabSettings {
        canvas: NewTabCanvas::Wallpaper,
        wallpaper_preset: WallpaperPreset::Nordic,
        wallpaper_file: Some("../escape.png".to_owned()),
        scrim: 95,
        tile_source: TileSource::Pinned,
        show_titles: false,
        compact_tiles: true,
        pinned_shortcuts: vec![
            NewTabShortcut {
                label: "  GitHub ".to_owned(),
                url: "github.com".to_owned(),
            },
            NewTabShortcut {
                label: "Bad".to_owned(),
                url: "javascript:alert(1)".to_owned(),
            },
        ],
        hidden_hosts: BTreeSet::from(["WWW.Accounts.Google.com.".to_owned()]),
    };
    let answer = w.ui("window.setNewTab", json!({ "settings": asked }))?;
    let expected = NewTabSettings {
        canvas: NewTabCanvas::Wallpaper,
        wallpaper_preset: WallpaperPreset::Nordic,
        wallpaper_file: None,
        scrim: NEWTAB_SCRIM_MAX,
        tile_source: TileSource::Pinned,
        show_titles: false,
        compact_tiles: true,
        pinned_shortcuts: vec![NewTabShortcut {
            label: "GitHub".to_owned(),
            url: "https://github.com/".to_owned(),
        }],
        hidden_hosts: BTreeSet::from(["accounts.google.com".to_owned()]),
    };
    assert_eq!(answer, serde_json::to_value(&expected)?);
    assert_eq!(w.state().settings.new_tab, expected);
    assert_eq!(written_new_tab(&w), Some(expected.clone()));

    // A no-op emits no extra SettingsChanged write.
    let written = w.host.persisted.len();
    w.ui("window.setNewTab", json!({ "settings": expected }))?;
    assert_eq!(w.host.persisted.len(), written);
    Ok(())
}

#[test]
fn set_new_tab_is_ui_only_and_refuses_bad_params() -> Res<()> {
    let mut w = World::new()?;
    let ok_params = json!({ "settings": NewTabSettings::default() });
    assert_eq!(
        code(w.script("window.setNewTab", ok_params.clone()))?,
        ErrorCode::SurfaceDenied
    );
    assert_eq!(
        code(w.internal("window.setNewTab", ok_params))?,
        ErrorCode::SurfaceDenied
    );
    for params in [
        json!({}),
        json!({ "settings": null }),
        json!({ "settings": 42 }),
        json!({ "settings": [] }),
        json!({ "settings": {}, "extra": true }),
    ] {
        assert_eq!(
            code(w.ui("window.setNewTab", params.clone()))?,
            ErrorCode::BadParams,
            "{params}"
        );
    }
    assert_eq!(
        code(w.ui("settings.set", json!({ "key": "new_tab", "value": {} })))?,
        ErrorCode::BadParams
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
            private: false,
            share_store_with: None,
            store: StoreKey::World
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
fn reload_from_origin_is_its_own_load_and_a_plain_reload_stays_reload() -> Res<()> {
    // P3e: ⌥⌘R sends `ReloadFromOrigin`, a load that marks the tab loading; `{}` is `Reload`.
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    w.web_event(WebEvent::LoadFinished { tab: a })?;
    assert!(!loading(&w, a)?);
    w.ui("tab.reload", json!({ "fromOrigin": true }))?;
    assert_eq!(
        w.web.applied.last(),
        Some(&Effect::ReloadFromOrigin { tab: a })
    );
    assert!(loading(&w, a)?, "a reload from origin is a load");
    w.web_event(WebEvent::LoadFinished { tab: a })?;
    assert!(!loading(&w, a)?);
    w.ui("tab.reload", json!({}))?;
    assert_eq!(w.web.applied.last(), Some(&Effect::Reload { tab: a }));
    w.ui("tab.reload", json!({ "id": a.0, "fromOrigin": false }))?;
    assert_eq!(w.web.applied.last(), Some(&Effect::Reload { tab: a }));
    // The script socket has it too, and an unknown param is still refused.
    w.script("tab.reload", json!({ "id": a.0, "fromOrigin": true }))?;
    assert_eq!(
        w.web.applied.last(),
        Some(&Effect::ReloadFromOrigin { tab: a })
    );
    assert_eq!(
        code(w.ui("tab.reload", json!({ "origin": true })))?,
        ErrorCode::BadParams
    );
    Ok(())
}

#[test]
fn page_saved_answers_its_reply_and_only_once() -> Res<()> {
    // P3e: `PageSaved` is routed like `ScreenshotDone`, to the `Wait::Eval` reply it names. Until
    // Stream A's `page.savePage` makes such a reply, a screenshot's stands in: the routing is the
    // wait's, not the command's.
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let shot = json!({ "id": a.0, "name": "emblem-test-shot.png" });
    let reply = w.pending("page.screenshot", shot.clone(), Call::script())?;
    w.web_event(WebEvent::PageSaved {
        reply,
        value: Ok(2_048),
    })?;
    assert_eq!(w.answers(reply), [&Ok(json!({ "bytes": 2_048 }))]);
    w.web_event(WebEvent::PageSaved {
        reply,
        value: Err("disk full".to_owned()),
    })?;
    assert_eq!(w.answers(reply).len(), 1, "a second answer is ignored");
    // A failure is the web engine's, with its reason.
    let reply = w.pending("page.screenshot", shot, Call::script())?;
    w.web_event(WebEvent::PageSaved {
        reply,
        value: Err("disk full".to_owned()),
    })?;
    let answers = w.answers(reply);
    let [Err(e)] = answers.as_slice() else {
        return Err(format!("want one error, got {answers:?}").into());
    };
    assert_eq!(
        (e.code, e.message.as_str()),
        (ErrorCode::WebEngine, "disk full")
    );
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
    // A script that closes the last tab leaves an empty strip and no view (the window opens a blank
    // tab instead: `closing_the_last_tab_from_the_window_opens_a_blank_one_with_the_field_focused`).
    w.script("tab.close", json!({}))?;
    assert!(w.state().strip.tabs.is_empty());
    assert_eq!(w.selected(), None);
    assert_eq!(code(w.ui("tab.close", json!({})))?, ErrorCode::NotFound);
    Ok(())
}

// ---- Task 14: field, history, Shield and page commands -----------------------------------------

/// The script that `page.text` runs in the page's isolated world: the text, cut one unit past the
/// cap (`MAX_PAGE_TEXT_UNITS`, 262,144).
const PAGE_TEXT_SCRIPT: &str = "(document.body ? document.body.innerText : '').slice(0, 262145)";

/// A state in the real world with `url` in the history, as a person who has visited it.
fn visited(urls: &[(&str, &str)]) -> Res<BrowserState> {
    let mut state = BrowserState::default();
    for (u, title) in urls {
        state.history.record(&url(u)?, title, Millis(1_000));
    }
    Ok(state)
}

/// The kinds of the suggestions in the answer of `field.suggest`, in order.
fn kinds(answer: &Value) -> Res<Vec<String>> {
    answer
        .as_array()
        .ok_or("not an array")?
        .iter()
        .map(|s| Ok(s["type"].as_str().ok_or("no type")?.to_owned()))
        .collect()
}

#[test]
fn suggest_has_no_effects() -> Res<()> {
    // A test world: its script sees the history too (R9), so both surfaces get the same lines.
    let mut state = visited(&[("https://example.com/docs", "Example docs")])?;
    state.world_is_test = true;
    let mut w = World::with_state(state)?;
    w.open(json!({ "url": "https://example.org/" }))?;
    let applied = w.web.applied.len();
    let persisted = w.host.persisted.len();
    let replies = w.host.replies.len();
    let tabs = w.ids();
    let history = w.state().history.clone();

    for call in [Call::ui(), Call::script()] {
        let out = w.exec("field.suggest", json!({ "text": "exam" }), call)?;
        // The site whose name it starts, the open tab, a page from the history, and the search
        // line, last.
        assert_eq!(kinds(&out)?, ["url", "openTab", "url", "search"], "{out}");
        assert_eq!(out[0]["url"], json!("https://example.com/"));
        assert_eq!(out[0]["inline"], json!(true));
        assert_eq!(out[2]["url"], json!("https://example.com/docs"));
        assert_eq!(out[2]["title"], json!("Example docs"));
        assert_eq!(out[2]["inline"], json!(false));
        assert_eq!(out[3]["query"], json!("exam"));
    }
    // R2: nothing was sent, nothing was written, nothing changed.
    assert_eq!(w.web.applied.len(), applied);
    assert_eq!(w.host.persisted.len(), persisted);
    assert_eq!(w.host.replies.len(), replies);
    assert_eq!(w.ids(), tabs);
    assert_eq!(w.state().history, history);
    // And it is a query: the engine itself refuses one that emits.
    let registry = Registry::build(cmds::all())?;
    let spec = registry.get("field.suggest").ok_or("no field.suggest")?;
    assert_eq!(spec.kind(), Kind::Query);
    // Nothing typed, nothing suggested.
    assert_eq!(w.ui("field.suggest", json!({ "text": "  " }))?, json!([]));
    Ok(())
}

#[test]
fn suggest_script_hides_private_tabs() -> Res<()> {
    for (world_is_test, script_sees_it) in [(false, false), (true, true)] {
        let mut w = World::with_state(BrowserState {
            world_is_test,
            ..BrowserState::default()
        })?;
        w.open(json!({ "url": "https://plain.example/" }))?;
        let p = w.open(json!({ "url": "https://private-marker.example/", "private": true }))?;

        // The window sees its own private tab, whatever the world.
        let ui = w.ui("field.suggest", json!({ "text": "private-marker" }))?;
        assert_eq!(kinds(&ui)?, ["openTab", "search"], "{ui}");
        assert_eq!(ui[0]["id"], json!(p.0));

        let script = w.script("field.suggest", json!({ "text": "private-marker" }))?;
        if script_sees_it {
            assert_eq!(kinds(&script)?, ["openTab", "search"], "{script}");
        } else {
            // R4: the script surface is told nothing of the private tab; only the search line is
            // left, which is the text the caller typed.
            assert_eq!(kinds(&script)?, ["search"], "{script}");
            assert!(!script.to_string().contains("private-marker.example"));
        }
        // A normal tab is suggested to both.
        let plain = w.script("field.suggest", json!({ "text": "plain" }))?;
        assert_eq!(kinds(&plain)?, ["openTab", "search"]);
    }
    Ok(())
}

#[test]
fn submit_search_uses_engine() -> Res<()> {
    let mut w = World::with_state(BrowserState {
        settings: Settings {
            search_engine: SearchEngine::Kagi,
            ..Settings::default()
        },
        ..BrowserState::default()
    })?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let out = w.ui(
        "field.submit",
        json!({ "text": "  rust lifetimes & borrows " }),
    )?;
    assert_eq!(out["id"], json!(a.0));
    assert_eq!(out["intent"], json!("search"));
    // The settings' engine, the trimmed text, the selected tab navigated (no new tab).
    let want = url(&SearchEngine::Kagi.query_url("rust lifetimes & borrows"))?;
    assert_eq!(
        want.as_str(),
        "https://kagi.com/search?q=rust+lifetimes+%26+borrows"
    );
    assert_eq!(w.tab(a)?.url, Some(want.clone()));
    assert_eq!(
        w.web.applied.last(),
        Some(&Effect::Navigate { tab: a, url: want })
    );
    assert_eq!(w.ids(), [a.0]);

    // The default engine is DuckDuckGo.
    let mut d = World::new()?;
    let b = d.open(json!({ "url": "https://b.example/" }))?;
    d.ui("field.submit", json!({ "text": "weather" }))?;
    assert_eq!(
        d.tab(b)?.url,
        Some(url("https://duckduckgo.com/?q=weather")?)
    );
    Ok(())
}

#[test]
fn submit_go_strips_click_ids_and_navigates_the_selected_tab() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let out = w.ui(
        "field.submit",
        json!({ "text": "shop.com/p?id=7&gclid=abc&fbclid=x" }),
    )?;
    assert_eq!(out["intent"], json!("go"));
    let clean = url("https://shop.com/p?id=7")?;
    assert_eq!(w.tab(a)?.url, Some(clean.clone()));
    assert_eq!(
        w.web.applied.last(),
        Some(&Effect::Navigate { tab: a, url: clean })
    );
    // Typed with a scheme, from the script surface: the same.
    w.script(
        "field.submit",
        json!({ "text": "https://b.example/?utm_source=x&msclkid=1" }),
    )?;
    assert_eq!(w.tab(a)?.url, Some(url("https://b.example/?utm_source=x")?));
    Ok(())
}

#[test]
fn submit_private_opens_private_tab() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let out = w.ui(
        "field.submit",
        json!({ "text": "example.com", "private": true }),
    )?;
    let p: TabId = serde_json::from_value(out["id"].clone())?;
    assert_ne!(p, a);
    assert!(w.tab(p)?.private);
    assert_eq!(w.selected(), Some(p));
    assert_eq!(
        w.web.applied.last(),
        Some(&Effect::CreateView {
            tab: p,
            url: Some(url("https://example.com/")?),
            private: true,
            share_store_with: None,
            store: StoreKey::World
        })
    );
    // The tab it was typed in is as it was.
    assert_eq!(w.tab(a)?.url, Some(url("https://a.example/")?));
    // R4: a private tab is not in the session the store keeps.
    let Some(Record::Session(doc)) = w.host.persisted.last() else {
        return Err("no session record".into());
    };
    assert_eq!(doc.tabs.len(), 1);

    // A search from the private field is a private search tab.
    let out = w.ui(
        "field.submit",
        json!({ "text": "weather", "private": true }),
    )?;
    let q: TabId = serde_json::from_value(out["id"].clone())?;
    assert!(w.tab(q)?.private);
    assert_eq!(
        w.tab(q)?.url,
        Some(url("https://duckduckgo.com/?q=weather")?)
    );
    Ok(())
}

#[test]
fn submit_opens_a_tab_when_none_is_selected() -> Res<()> {
    let mut w = World::new()?;
    assert_eq!(w.selected(), None);
    let out = w.ui(
        "field.submit",
        json!({ "text": "https://example.com/?gclid=1" }),
    )?;
    let id: TabId = serde_json::from_value(out["id"].clone())?;
    assert_eq!(w.selected(), Some(id));
    assert!(!w.tab(id)?.private);
    assert_eq!(w.tab(id)?.url, Some(url("https://example.com/")?));
    assert_eq!(w.life(id)?, Life::Active);
    Ok(())
}

#[test]
fn submit_navigates_a_selected_tab_that_has_no_view() -> Res<()> {
    // The same path as `tab.navigate`: a crashed selected tab gets a new view at the page.
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    w.crash(a)?;
    w.crash(a)?;
    assert_eq!(
        w.life(a)?,
        Life::Crashed {
            auto_reloaded: true
        }
    );
    w.ui("field.submit", json!({ "text": "https://b.example/" }))?;
    assert_eq!(
        w.web.applied.last(),
        Some(&Effect::CreateView {
            tab: a,
            url: Some(url("https://b.example/")?),
            private: false,
            share_store_with: None,
            store: StoreKey::World
        })
    );
    assert_eq!(w.life(a)?, Life::Active);
    Ok(())
}

#[test]
fn submit_with_nothing_typed_is_bad_params() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let applied = w.web.applied.len();
    for text in ["", "   ", "\t\n"] {
        assert_eq!(
            code(w.ui("field.submit", json!({ "text": text })))?,
            ErrorCode::BadParams,
            "{text:?}"
        );
    }
    assert_eq!(w.web.applied.len(), applied);
    assert_eq!(w.ids(), [a.0]);
    Ok(())
}

/// QA F-E: `emblem://nonsense` and `emblem://` were sent to the search engine. Now nothing is
/// opened, navigated or written, and the answer names the page for the notice.
#[test]
fn submit_of_an_unknown_emblem_page_sends_nothing_anywhere() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let before = w.tab(a)?.url.clone();
    let applied = w.web.applied.len();
    let records = w.host.persisted.len();
    for (text, name) in [
        ("emblem://nonsense", "nonsense"),
        ("  EMBLEM://NonSense/x ", "nonsense"),
        ("emblem://", ""),
        ("emblem:", ""),
        ("emblem://newtab", "newtab"),
    ] {
        for private in [false, true] {
            let err = w
                .ui("field.submit", json!({ "text": text, "private": private }))
                .expect_err(text);
            assert_eq!(err.code, ErrorCode::NotFound, "{text:?}");
            assert_eq!(
                err.message,
                format!("{}: {name}", cmds::NO_SUCH_PAGE),
                "{text:?}"
            );
        }
    }
    // No navigation (to a search engine or anywhere), no new tab, nothing written.
    assert_eq!(w.web.applied.len(), applied);
    assert!(
        !w.web.applied.iter().any(
            |e| matches!(e, Effect::Navigate { url, .. } if url.as_str().contains("duckduckgo"))
        )
    );
    assert_eq!(w.ids(), [a.0]);
    assert_eq!(w.tab(a)?.url, before);
    assert_eq!(w.host.persisted.len(), records);
    // A page Emblem has still opens from the field.
    let out = w.ui("field.submit", json!({ "text": "emblem://history" }))?;
    assert_eq!(out["intent"], json!("go"));
    assert_eq!(w.tab(a)?.url, Some(url("emblem://history")?));
    Ok(())
}

#[test]
fn focus_is_a_window_command_that_asks_for_the_focus() -> Res<()> {
    let mut w = World::new()?;
    w.ui("field.focus", json!({}))?;
    assert_eq!(w.web.applied, [Effect::FocusField]);
    assert_eq!(
        code(w.script("field.focus", json!({})))?,
        ErrorCode::SurfaceDenied
    );
    Ok(())
}

/// The visits the host was asked to write.
fn visit_records(w: &World) -> Vec<(&String, &emblem_domain::history::Entry)> {
    w.host
        .persisted
        .iter()
        .filter_map(|r| match r {
            Record::Visit { key, entry } => Some((key, entry)),
            _ => None,
        })
        .collect()
}

#[test]
fn visit_recorded_for_normal_tab_only() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let p = w.open(json!({ "url": "https://p.example/", "private": true }))?;
    let b = {
        let out = w.script("tab.new", json!({ "url": "https://bench.example/" }))?;
        serde_json::from_value::<TabId>(out["id"].clone())?
    };
    assert_eq!(w.tab(b)?.origin, TabOrigin::Bench);
    assert!(visit_records(&w).is_empty());

    // A normal tab: the page is recorded when it is committed. Its own title comes after, in
    // `Title`, and goes on the same entry (not on the page before it).
    let next = url("https://a.example/next?x=1#frag")?;
    w.web_event(WebEvent::Committed {
        tab: a,
        url: next.clone(),
    })?;
    assert_eq!(w.tab(a)?.url, Some(next.clone()));
    let entry = w.state().history.get(&next).ok_or("not in the history")?;
    assert_eq!(
        (entry.count, entry.title.as_str(), entry.last),
        (1, "", Millis(0))
    );
    w.web_event(WebEvent::Title {
        tab: a,
        title: "A next".to_owned(),
    })?;
    let entry = w.state().history.get(&next).ok_or("not in the history")?;
    assert_eq!(
        (entry.count, entry.title.as_str(), entry.last),
        (1, "A next", Millis(0))
    );
    // Each record is the entry as the history has it after the event.
    let records = visit_records(&w);
    assert_eq!(records.len(), 2);
    let (key, last) = records.last().copied().ok_or("no visit record")?;
    assert_eq!(key, "https://a.example/next?x=1");
    assert_eq!((last.count, last.title.as_str()), (1, "A next"));
    // A second visit counts again, at the time of the event.
    w.clock.advance(5_000);
    w.web_event(WebEvent::Committed {
        tab: a,
        url: next.clone(),
    })?;
    let entry = w.state().history.get(&next).ok_or("not in the history")?;
    assert_eq!(
        (entry.count, entry.last, entry.title.as_str()),
        (2, Millis(5_000), "A next")
    );

    // R4: a private tab and a bench tab keep nothing, in memory or on disk.
    let before = w.state().history.clone();
    let recorded = visit_records(&w).len();
    for (tab, page) in [
        (p, "https://p.example/secret"),
        (b, "https://bench.example/x"),
    ] {
        let page = url(page)?;
        w.web_event(WebEvent::Committed {
            tab,
            url: page.clone(),
        })?;
        w.web_event(WebEvent::Title {
            tab,
            title: "hidden".to_owned(),
        })?;
        assert_eq!(
            w.tab(tab)?.url,
            Some(page.clone()),
            "the tab still follows its page"
        );
        assert_eq!(w.tab(tab)?.title, "hidden");
        assert!(w.state().history.get(&page).is_none());
    }
    assert_eq!(w.state().history, before);
    assert_eq!(visit_records(&w).len(), recorded);
    let on_disk = format!("{:?}", w.host.persisted);
    assert!(
        !on_disk.contains("secret")
            && !on_disk.contains("bench.example")
            && !on_disk.contains("hidden"),
        "{on_disk}"
    );
    Ok(())
}

#[test]
fn history_titles_follow_their_page() -> Res<()> {
    // The page's title arrives after it is committed, so a title can only belong to the page the
    // tab is on when it arrives, never to the one before it, and a revisit keeps it.
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let page = |name: &str| url(&format!("https://{name}.example/"));
    let go = |w: &mut World, name: &str, title: &str| -> Res<()> {
        w.web_event(WebEvent::Committed {
            tab: a,
            url: page(name)?,
        })?;
        w.web_event(WebEvent::LoadFinished { tab: a })?;
        w.web_event(WebEvent::Title {
            tab: a,
            title: title.to_owned(),
        })?;
        Ok(())
    };
    let history_of = |w: &World, name: &str| -> Res<(String, u32)> {
        let e = w
            .state()
            .history
            .get(&page(name)?)
            .ok_or("not in the history")?;
        Ok((e.title.clone(), e.count))
    };

    go(&mut w, "a", "Page A")?;
    go(&mut w, "b", "Page B")?;
    go(&mut w, "c", "Page C")?;
    assert_eq!(history_of(&w, "a")?, ("Page A".to_owned(), 1));
    assert_eq!(history_of(&w, "b")?, ("Page B".to_owned(), 1));
    assert_eq!(history_of(&w, "c")?, ("Page C".to_owned(), 1));

    // Back to B: committed while the tab still shows C's title. B keeps its own, and counts twice.
    w.web_event(WebEvent::Committed {
        tab: a,
        url: page("b")?,
    })?;
    assert_eq!(w.tab(a)?.title, "Page C");
    assert_eq!(history_of(&w, "b")?, ("Page B".to_owned(), 2));
    assert_eq!(history_of(&w, "c")?, ("Page C".to_owned(), 1));
    w.web_event(WebEvent::Title {
        tab: a,
        title: "Page B".to_owned(),
    })?;
    assert_eq!(history_of(&w, "b")?, ("Page B".to_owned(), 2));
    assert_eq!(history_of(&w, "a")?, ("Page A".to_owned(), 1));
    // A blank title (a page that has none yet) erases nothing.
    w.web_event(WebEvent::Title {
        tab: a,
        title: String::new(),
    })?;
    assert_eq!(history_of(&w, "b")?, ("Page B".to_owned(), 2));
    // What the store was told is the same: the last record for each page.
    let last = |key: &str| {
        visit_records(&w)
            .into_iter()
            .rev()
            .find(|(k, _)| k.as_str() == key)
            .map(|(_, e)| (e.title.clone(), e.count))
    };
    assert_eq!(last("https://b.example/"), Some(("Page B".to_owned(), 2)));
    assert_eq!(last("https://c.example/"), Some(("Page C".to_owned(), 1)));
    Ok(())
}

#[test]
fn visit_is_not_recorded_for_about_pages_or_unknown_tabs() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let blank = url("about:blank")?;
    w.web_event(WebEvent::Committed {
        tab: a,
        url: blank.clone(),
    })?;
    // Its title is not for the history either.
    w.web_event(WebEvent::Title {
        tab: a,
        title: "blank".to_owned(),
    })?;
    assert_eq!(w.tab(a)?.url, Some(blank));
    assert!(w.state().history.is_empty());
    w.web_event(WebEvent::Committed {
        tab: TabId(99),
        url: url("https://ghost.example/")?,
    })?;
    assert!(w.state().history.is_empty());
    assert!(
        !w.host
            .persisted
            .iter()
            .any(|r| matches!(r, Record::Visit { .. }))
    );
    Ok(())
}

/// The last `InstallRules` the web engine got, parsed.
fn installed(w: &World) -> Res<(Vec<Value>, [u8; 32], String)> {
    let Some(Effect::InstallRules { json, hash }) = w.web.applied.last() else {
        return Err(format!("last effect: {:?}", w.web.applied.last()).into());
    };
    let rules: Vec<Value> = serde_json::from_str(json)?;
    Ok((rules, *hash, json.clone()))
}

#[test]
fn shield_pause_reinstalls_rules_with_ignore() -> Res<()> {
    let mut w = World::new()?;
    w.open(json!({ "url": "https://a.example/" }))?;

    // Normalised: lower case, one trailing dot dropped.
    w.ui(
        "shield.pause",
        json!({ "host": "Example.COM.", "paused": true }),
    )?;
    let hosts = &w.state().settings.shield_paused_hosts;
    assert_eq!(
        hosts.iter().map(String::as_str).collect::<Vec<_>>(),
        ["example.com"]
    );
    // The pause is a settings change, so it is saved.
    let Some(Record::Settings(saved)) = w.host.persisted.last() else {
        return Err("no settings record".into());
    };
    assert!(saved.shield_paused_hosts.contains("example.com"));

    let (rules, hash, json) = installed(&w)?;
    let last = rules.last().ok_or("no rules")?;
    assert_eq!(last["action"]["type"], json!("ignore-previous-rules"));
    assert!(
        last["trigger"]["if-top-url"][0]
            .as_str()
            .ok_or("no if-top-url")?
            .contains("example\\.com")
    );
    // The hash names this JSON, and the list's id is built from it.
    assert_eq!(hash, content_rules_hash(&json));
    let paused_id = rule_list_id(&hash);
    assert!(
        paused_id.starts_with("emblem-shield-v1-") && paused_id.len() == 33,
        "{paused_id}"
    );
    assert_eq!(w.web.rules_installed, 1);

    // Lifting the pause installs the list without the ignore rule, under another name.
    w.ui(
        "shield.pause",
        json!({ "host": "example.com", "paused": false }),
    )?;
    assert!(w.state().settings.shield_paused_hosts.is_empty());
    let (rules, hash2, _) = installed(&w)?;
    assert!(
        rules
            .iter()
            .all(|r| r["action"]["type"] != "ignore-previous-rules")
    );
    assert_ne!(rule_list_id(&hash2), paused_id);
    assert_eq!(w.web.rules_installed, 2);
    assert_eq!(w.web.rules_removed, 0);

    // Pausing twice is not an error.
    w.ui(
        "shield.pause",
        json!({ "host": "example.com", "paused": true }),
    )?;
    w.ui(
        "shield.pause",
        json!({ "host": "example.com", "paused": true }),
    )?;
    assert_eq!(
        w.state().settings.shield_paused_hosts,
        BTreeSet::from(["example.com".to_owned()])
    );
    // The rules are the same as after the first pause: one ignore rule for the host, not two.
    let (rules, again, _) = installed(&w)?;
    let ignores = rules
        .iter()
        .filter(|r| r["action"]["type"] == "ignore-previous-rules")
        .count();
    assert_eq!(ignores, 1);
    let Some(Record::Settings(saved)) = w.host.persisted.last() else {
        return Err("no settings record".into());
    };
    assert_eq!(
        saved.shield_paused_hosts,
        w.state().settings.shield_paused_hosts
    );
    assert_eq!(w.web.rules_installed, 4);
    assert_eq!(rule_list_id(&again).len(), 33);
    Ok(())
}

#[test]
fn shield_pause_refuses_a_host_that_is_not_one() -> Res<()> {
    let mut w = World::new()?;
    w.open(json!({ "url": "https://a.example/" }))?;
    for host in [
        "",
        "  ",
        ".",
        "a b",
        "https://a.example",
        "a.example/x",
        "[::1]",
    ] {
        assert_eq!(
            code(w.ui("shield.pause", json!({ "host": host, "paused": true })))?,
            ErrorCode::BadParams,
            "{host:?}"
        );
    }
    assert!(w.state().settings.shield_paused_hosts.is_empty());
    assert_eq!(w.web.rules_installed, 0);
    // It is for the window only.
    assert_eq!(
        code(w.script(
            "shield.pause",
            json!({ "host": "a.example", "paused": true })
        ))?,
        ErrorCode::SurfaceDenied
    );
    Ok(())
}

#[test]
fn pause_refused_from_private_tab() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let p = w.open(json!({ "url": "https://p.example/", "private": true }))?;
    assert_eq!(w.selected(), Some(p));
    let applied = w.web.applied.len();
    let persisted = w.host.persisted.len();

    // The paused host would be saved with the settings: a trace of the private tab.
    let e = w
        .ui(
            "shield.pause",
            json!({ "host": "p.example", "paused": true }),
        )
        .err()
        .ok_or("expected an error")?;
    assert_eq!(e.code, ErrorCode::Unavailable);
    assert!(e.message.contains("not from a private tab"), "{e}");
    assert!(w.state().settings.shield_paused_hosts.is_empty());
    assert_eq!(w.web.applied.len(), applied);
    assert_eq!(w.host.persisted.len(), persisted);
    // Lifting a pause is refused too: the same tab, the same settings.
    assert_eq!(
        code(w.ui(
            "shield.pause",
            json!({ "host": "p.example", "paused": false })
        ))?,
        ErrorCode::Unavailable
    );

    // From a normal tab it works.
    w.ui("tab.select", json!({ "id": a.0 }))?;
    w.ui(
        "shield.pause",
        json!({ "host": "a.example", "paused": true }),
    )?;
    assert!(w.state().settings.shield_paused_hosts.contains("a.example"));
    Ok(())
}

#[test]
fn shield_install_builds_the_rules_from_the_default_list_and_the_paused_hosts() -> Res<()> {
    let mut state = BrowserState::default();
    state
        .settings
        .shield_paused_hosts
        .insert("paused.example".to_owned());
    let mut w = World::with_state(state)?;
    w.internal("shield.install", json!({}))?;
    let (rules, hash, json) = installed(&w)?;
    let blocks = rules
        .iter()
        .filter(|r| r["action"]["type"] == "block")
        .count();
    assert!(blocks >= 40, "{blocks} block rules");
    let last = rules.last().ok_or("no rules")?;
    assert_eq!(last["action"]["type"], json!("ignore-previous-rules"));
    assert_eq!(hash, content_rules_hash(&json));
    assert_eq!(w.web.rules_installed, 1);
    // At launch only: no outside caller reaches it.
    for call in [Call::ui(), Call::script()] {
        assert_eq!(
            code(w.exec("shield.install", json!({}), call))?,
            ErrorCode::SurfaceDenied
        );
    }
    // It changes nothing in the state and writes nothing.
    assert!(w.host.persisted.is_empty());
    Ok(())
}

#[test]
fn shield_off_removes_rules() -> Res<()> {
    let mut w = World::with_state(BrowserState {
        settings: Settings {
            shield: false,
            ..Settings::default()
        },
        ..BrowserState::default()
    })?;
    w.open(json!({ "url": "https://a.example/" }))?;
    // At launch with the Shield off: nothing is compiled, whatever is installed is removed. (WebKit
    // refuses a list with no rules, so `[]` is never sent.)
    w.internal("shield.install", json!({}))?;
    assert_eq!(w.web.applied.last(), Some(&Effect::RemoveRules));
    assert_eq!(w.web.rules_removed, 1);
    // Pausing a host while it is off keeps the setting and also removes: there is nothing to pause.
    w.ui(
        "shield.pause",
        json!({ "host": "example.com", "paused": true }),
    )?;
    assert_eq!(w.web.applied.last(), Some(&Effect::RemoveRules));
    assert!(
        w.state()
            .settings
            .shield_paused_hosts
            .contains("example.com")
    );
    assert_eq!(w.web.rules_removed, 2);
    assert_eq!(w.web.rules_installed, 0);
    assert!(
        !w.web
            .applied
            .iter()
            .any(|e| matches!(e, Effect::InstallRules { .. })),
        "{:?}",
        w.web.applied
    );
    Ok(())
}

#[test]
fn page_text_resolves_from_eval_result() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let reply = w.pending("page.text", json!({ "id": a.0 }), Call::script())?;
    // The script runs in the page, and a timer bounds the wait: one reply id for both.
    let n = w.web.applied.len();
    assert_eq!(
        w.web.applied.get(n - 2..),
        Some(
            &[
                Effect::Eval {
                    tab: a,
                    script: PAGE_TEXT_SCRIPT.to_owned(),
                    reply,
                    max_units: cmds::MAX_PAGE_TEXT_UNITS + 1,
                },
                Effect::Timer {
                    after_ms: 10_000,
                    reply
                },
            ][..]
        )
    );
    assert!(w.answers(reply).is_empty(), "not answered yet");

    w.web_event(WebEvent::EvalResult {
        reply,
        value: Ok("Hello, page".to_owned()),
    })?;
    assert_eq!(w.answers(reply), [&Ok(json!("Hello, page"))]);
    // The timer comes later and finds nothing waiting: the first answer won.
    w.web_event(WebEvent::TimerFired { reply })?;
    assert_eq!(w.answers(reply).len(), 1);

    // A page that cannot run it is a web engine error.
    let reply = w.pending("page.text", json!({ "id": a.0 }), Call::script())?;
    w.web_event(WebEvent::EvalResult {
        reply,
        value: Err("TypeError".to_owned()),
    })?;
    let [Err(e)] = w.answers(reply)[..] else {
        return Err("expected one error".into());
    };
    assert_eq!(e.code, ErrorCode::WebEngine);
    Ok(())
}

/// Task 17 (B1, R1/R5): `page.text` carries at most `MAX_PAGE_TEXT_UNITS` UTF-16 units of the page's
/// text. The script cuts the text in the page (one unit over the cap, so the engine can tell), the
/// web engine copies no more than that, and a longer text answers `{text, truncated: true}`: at
/// most the cap plus a fixed overhead. A pair split by the cut is left out whole (no half of it, no
/// U+FFFD). A text at the cap is the plain string, as before.
#[test]
fn page_text_over_the_cap_answers_truncated() -> Res<()> {
    let cap = cmds::MAX_PAGE_TEXT_UNITS;
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let reply = w.pending("page.text", json!({ "id": a.0 }), Call::script())?;
    let asked = w
        .web
        .applied
        .iter()
        .rev()
        .find_map(|e| match e {
            Effect::Eval {
                script, max_units, ..
            } => Some((script.clone(), *max_units)),
            _ => None,
        })
        .ok_or("no Eval")?;
    assert_eq!(asked, (cmds::page_text_script(), cap + 1));
    assert!(
        asked.0.contains(&format!(".slice(0, {})", cap + 1)),
        "{}",
        asked.0
    );

    // One unit over: cut to the cap and marked.
    w.web_event(WebEvent::EvalResult {
        reply,
        value: Ok("a".repeat(cap + 1)),
    })?;
    let [Ok(answer)] = w.answers(reply)[..] else {
        return Err("expected one answer".into());
    };
    assert_eq!(answer["truncated"], json!(true));
    assert_eq!(answer["text"].as_str().map(str::len), Some(cap));
    let overhead = answer.to_string().len() - cap;
    assert!(overhead <= 32, "overhead {overhead}");

    // A pair across the cut: the character that does not fit is left out whole.
    let reply = w.pending("page.text", json!({ "id": a.0 }), Call::script())?;
    let mut text = "a".repeat(cap - 1);
    text.push('\u{1f600}');
    w.web_event(WebEvent::EvalResult {
        reply,
        value: Ok(text),
    })?;
    let [Ok(answer)] = w.answers(reply)[..] else {
        return Err("expected one answer".into());
    };
    assert_eq!(answer["truncated"], json!(true));
    assert_eq!(answer["text"].as_str(), Some("a".repeat(cap - 1).as_str()));

    // At the cap (a pair ending exactly on it): the plain string, unchanged.
    let reply = w.pending("page.text", json!({ "id": a.0 }), Call::script())?;
    let mut text = "a".repeat(cap - 2);
    text.push('\u{1f600}');
    w.web_event(WebEvent::EvalResult {
        reply,
        value: Ok(text.clone()),
    })?;
    assert_eq!(w.answers(reply), [&Ok(json!(text))]);
    Ok(())
}

#[test]
fn page_text_times_out() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let reply = w.pending("page.text", json!({ "id": a.0 }), Call::script())?;
    w.web_event(WebEvent::TimerFired { reply })?;
    let [Err(e)] = w.answers(reply)[..] else {
        return Err("expected one error".into());
    };
    assert_eq!(e.code, ErrorCode::Timeout);
    // The page answers too late: ignored.
    w.web_event(WebEvent::EvalResult {
        reply,
        value: Ok("late".to_owned()),
    })?;
    assert_eq!(w.answers(reply).len(), 1);
    Ok(())
}

/// `page.text`, `page.screenshot` and `tab.wait` on a tab with no view answer `Unavailable` at
/// once.
fn assert_unavailable_page_commands(w: &mut World, tab: TabId) -> Res<()> {
    for (id, params) in [
        ("page.text", json!({ "id": tab.0 })),
        (
            "page.screenshot",
            json!({ "id": tab.0, "name": "emblem-test-shot.png" }),
        ),
        ("tab.wait", json!({ "id": tab.0, "timeout_ms": 1000 })),
    ] {
        assert_eq!(
            code(w.script(id, params))?,
            ErrorCode::Unavailable,
            "{id} {tab:?}"
        );
    }
    Ok(())
}

#[test]
fn page_text_on_sleeping_tab_unavailable() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let b = w.open(json!({ "url": "https://b.example/", "background": true }))?;
    let c = w.open(json!({ "url": "https://c.example/", "background": true }))?;
    // C crashes off screen, then the tick puts B to sleep (a crashed tab is never put to sleep).
    w.crash(c)?;
    assert_eq!(
        w.life(c)?,
        Life::Crashed {
            auto_reloaded: false
        }
    );
    w.clock.set(SLEEP_AFTER);
    w.internal("tabs.tick", json!({}))?;
    assert_eq!(w.life(b)?, Life::Sleeping);
    assert_eq!(
        w.life(c)?,
        Life::Crashed {
            auto_reloaded: false
        }
    );
    let applied = w.web.applied.len();

    // No view, no page to read: at once, nothing waits and nothing is sent.
    for tab in [b, c] {
        assert_unavailable_page_commands(&mut w, tab)?;
    }
    assert_eq!(w.web.applied.len(), applied);
    // A restored tab that was never opened is a record: no view either.
    let mut r = World::new()?;
    let urls = pages(2);
    r.restore(&unpinned(&urls), Some(0))?;
    assert_eq!(r.life(TabId(2))?, Life::Record);
    assert_unavailable_page_commands(&mut r, TabId(2))?;
    assert_eq!(
        r.count(|e| matches!(e, Effect::Eval { .. } | Effect::Screenshot { .. })),
        0
    );
    // A tab that does not exist is not found.
    assert_eq!(
        code(w.script("page.text", json!({ "id": 99 })))?,
        ErrorCode::NotFound
    );
    // The tab with a view works.
    w.pending("page.text", json!({ "id": a.0 }), Call::script())?;
    Ok(())
}

#[test]
fn page_commands_on_a_private_tab_are_not_found_in_a_real_world() -> Res<()> {
    for (world_is_test, allowed) in [(false, false), (true, true)] {
        let mut w = World::with_state(BrowserState {
            world_is_test,
            ..BrowserState::default()
        })?;
        let p = w.open(json!({ "url": "https://p.example/", "private": true }))?;
        let text = w.pending("page.text", json!({ "id": p.0 }), Call::script());
        let shot = w.pending(
            "page.screenshot",
            json!({ "id": p.0, "name": "emblem-test-shot.png" }),
            Call::script(),
        );
        let wait = w.pending(
            "tab.wait",
            json!({ "id": p.0, "timeout_ms": 1000 }),
            Call::script(),
        );
        if allowed {
            text?;
            shot?;
            wait?;
        } else {
            // R4: the script surface cannot read a private page, and is not told it exists.
            for r in [text, shot, wait] {
                assert_eq!(r.err().map(|e| e.code), Some(ErrorCode::NotFound));
            }
            assert!(
                !w.web
                    .applied
                    .iter()
                    .any(|e| matches!(e, Effect::Eval { .. } | Effect::Screenshot { .. }))
            );
        }
    }
    Ok(())
}

#[test]
fn page_screenshot_resolves_on_done_or_times_out() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let reply = w.pending(
        "page.screenshot",
        json!({ "id": a.0, "name": "emblem-test-shot.png" }),
        Call::script(),
    )?;
    let n = w.web.applied.len();
    assert_eq!(
        w.web.applied.get(n - 2..),
        Some(
            &[
                Effect::Screenshot {
                    tab: a,
                    name: "emblem-test-shot.png".to_owned(),
                    reply
                },
                Effect::Timer {
                    after_ms: 10_000,
                    reply
                },
            ][..]
        )
    );
    w.web_event(WebEvent::ScreenshotDone { reply, ok: true })?;
    assert_eq!(w.answers(reply), [&Ok(Value::Null)]);
    w.web_event(WebEvent::TimerFired { reply })?;
    assert_eq!(w.answers(reply).len(), 1);

    // A failed picture is a web engine error; a silent page is a timeout.
    let failed = w.pending(
        "page.screenshot",
        json!({ "id": a.0, "name": "emblem-test-shot.png" }),
        Call::script(),
    )?;
    w.web_event(WebEvent::ScreenshotDone {
        reply: failed,
        ok: false,
    })?;
    assert_eq!(
        w.answers(failed)
            .first()
            .map(|r| r.as_ref().err().map(|e| e.code)),
        Some(Some(ErrorCode::WebEngine))
    );
    let silent = w.pending(
        "page.screenshot",
        json!({ "id": a.0, "name": "emblem-test-shot.png" }),
        Call::script(),
    )?;
    w.web_event(WebEvent::TimerFired { reply: silent })?;
    assert_eq!(
        w.answers(silent)
            .first()
            .map(|r| r.as_ref().err().map(|e| e.code)),
        Some(Some(ErrorCode::Timeout))
    );

    // Closing the tab fails a wait that is still open (`Wait::Eval` covers screenshots too).
    let open = w.pending(
        "page.screenshot",
        json!({ "id": a.0, "name": "emblem-test-shot.png" }),
        Call::script(),
    )?;
    w.ui("tab.close", json!({ "id": a.0 }))?;
    assert_eq!(
        w.answers(open)
            .first()
            .map(|r| r.as_ref().err().map(|e| e.code)),
        Some(Some(ErrorCode::NotFound))
    );
    Ok(())
}

#[test]
fn page_screenshot_takes_a_file_name_only() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let long_ok = format!("{}.png", "a".repeat(60));
    assert_eq!(long_ok.len(), 64);
    let too_long = format!("{}.png", "a".repeat(61));
    // A file name: letters, digits, `.`, `_` and `-`, 1 to 64 of them, ending in `.png`, and not
    // starting with a dot. Anything with a directory, a link or a trick in it is refused, so the
    // web engine only ever writes `<world>/screenshots/<name>`.
    for bad in [
        "",
        ".png",
        ".hidden.png",
        "shot",
        "shot.jpg",
        "shot.PNG",
        "shot.png ",
        "shot.png\n",
        "a b.png",
        "a/b.png",
        "/tmp/shot.png",
        "../shot.png",
        "..",
        "dir\\shot.png",
        "sh\u{0}ot.png",
        "\u{e9}.png",
        "shot.png.exe",
        too_long.as_str(),
    ] {
        assert_eq!(
            code(w.script("page.screenshot", json!({ "id": a.0, "name": bad })))?,
            ErrorCode::BadParams,
            "{bad:?}"
        );
    }
    // The old form, a path, is not a parameter any more.
    assert_eq!(
        code(w.script(
            "page.screenshot",
            json!({ "id": a.0, "path": "/tmp/shot.png" })
        ))?,
        ErrorCode::BadParams
    );
    assert!(
        !w.web
            .applied
            .iter()
            .any(|e| matches!(e, Effect::Screenshot { .. }))
    );
    for good in [
        "shot.png",
        "a-b_c.1.png",
        "1.png",
        "_x.png",
        long_ok.as_str(),
    ] {
        let reply = w.pending(
            "page.screenshot",
            json!({ "id": a.0, "name": good }),
            Call::script(),
        )?;
        assert!(
            w.web.applied.contains(&Effect::Screenshot {
                tab: a,
                name: good.to_owned(),
                reply
            }),
            "{good}"
        );
    }
    Ok(())
}

#[test]
fn wait_times_out() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let reply = w.pending(
        "tab.wait",
        json!({ "id": a.0, "timeout_ms": 2500 }),
        Call::script(),
    )?;
    assert_eq!(
        w.web.applied.last(),
        Some(&Effect::Timer {
            after_ms: 2500,
            reply
        })
    );
    assert!(w.answers(reply).is_empty());
    w.web_event(WebEvent::TimerFired { reply })?;
    let [Err(e)] = w.answers(reply)[..] else {
        return Err("expected one error".into());
    };
    assert_eq!(e.code, ErrorCode::Timeout);
    // The load comes after the timeout: the first answer won.
    w.web_event(WebEvent::LoadFinished { tab: a })?;
    assert_eq!(w.answers(reply).len(), 1);
    Ok(())
}

#[test]
fn wait_resolves_on_load_finished() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let b = w.open(json!({ "url": "https://b.example/", "background": true }))?;
    let reply = w.pending(
        "tab.wait",
        json!({ "id": a.0, "timeout_ms": 60_000 }),
        Call::script(),
    )?;
    // Another tab's load is not this one's.
    w.web_event(WebEvent::LoadFinished { tab: b })?;
    assert!(w.answers(reply).is_empty());
    w.web_event(WebEvent::LoadFinished { tab: a })?;
    assert_eq!(w.answers(reply), [&Ok(Value::Null)]);
    // The timer that bounded it fires later: nothing more is said.
    w.web_event(WebEvent::TimerFired { reply })?;
    assert_eq!(w.answers(reply).len(), 1);

    // B finished loading above, so there is nothing to wait for: it answers at once.
    assert_eq!(
        w.script("tab.wait", json!({ "id": b.0, "timeout_ms": 60_000 }))?,
        Value::Null
    );

    // A tab closed while waited for ends the wait (the engine's rule for `Wait::Loaded`).
    let c = w.open(json!({ "url": "https://c.example/", "background": true }))?;
    let reply = w.pending(
        "tab.wait",
        json!({ "id": c.0, "timeout_ms": 60_000 }),
        Call::script(),
    )?;
    w.ui("tab.close", json!({ "id": c.0 }))?;
    let [Err(e)] = w.answers(reply)[..] else {
        return Err("expected one error".into());
    };
    assert_eq!(e.code, ErrorCode::NotFound);
    Ok(())
}

#[test]
fn wait_needs_a_tab_and_a_bounded_timeout() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    assert_eq!(
        code(w.script("tab.wait", json!({ "id": 99, "timeout_ms": 1000 })))?,
        ErrorCode::NotFound
    );
    // Every wait has a timeout: none is 0, and none is so long that it is no timeout at all.
    for timeout_ms in [
        json!(0),
        json!(600_001),
        json!(u64::MAX),
        json!(-1),
        json!("soon"),
    ] {
        assert_eq!(
            code(w.script("tab.wait", json!({ "id": a.0, "timeout_ms": timeout_ms })))?,
            ErrorCode::BadParams,
            "{timeout_ms}"
        );
    }
    assert_eq!(
        code(w.script("tab.wait", json!({ "id": a.0 })))?,
        ErrorCode::BadParams
    );
    w.pending(
        "tab.wait",
        json!({ "id": a.0, "timeout_ms": 600_000 }),
        Call::script(),
    )?;
    // A tab with no view has no page to wait for: `Unavailable` at once, with no wait and no
    // timer (see also `page_text_on_sleeping_tab_unavailable`).
    let urls = pages(2);
    let mut r = World::new()?;
    r.restore(&unpinned(&urls), Some(0))?;
    let applied = r.web.applied.len();
    assert_eq!(
        code(r.script("tab.wait", json!({ "id": 2, "timeout_ms": 1000 })))?,
        ErrorCode::Unavailable
    );
    assert_eq!(r.web.applied.len(), applied);
    // It is for scripts only.
    assert_eq!(
        code(w.ui("tab.wait", json!({ "id": a.0, "timeout_ms": 1000 })))?,
        ErrorCode::SurfaceDenied
    );
    Ok(())
}

#[test]
fn a_crash_ends_the_waits_on_that_tab() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let text = w.pending("page.text", json!({ "id": a.0 }), Call::script())?;
    let wait = w.pending(
        "tab.wait",
        json!({ "id": a.0, "timeout_ms": 5000 }),
        Call::script(),
    )?;
    w.crash(a)?;
    for reply in [text, wait] {
        let [Err(e)] = w.answers(reply)[..] else {
            return Err("expected one error".into());
        };
        assert_eq!(e.code, ErrorCode::WebEngine);
    }
    Ok(())
}

#[test]
fn navigate_unselected_sleeping_tab_loads_new_url_on_wake() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let b = w.open(json!({ "url": "https://b.example/", "background": true }))?;
    w.clock.set(SLEEP_AFTER);
    w.internal("tabs.tick", json!({}))?;
    assert_eq!(w.life(b)?, Life::Sleeping);
    assert_eq!(w.selected(), Some(a));

    // The kept state is of the old page: it is forgotten, and the tab is a record at the new URL.
    w.ui(
        "tab.navigate",
        json!({ "id": b.0, "url": "https://c.example/?gclid=1" }),
    )?;
    let c = url("https://c.example/")?;
    assert_eq!(w.tab(b)?.url, Some(c.clone()));
    assert_eq!(w.life(b)?, Life::Record);
    assert_eq!(w.tab(b)?.surface, None);
    assert_eq!(
        w.web.applied.last(),
        Some(&Effect::DestroyView {
            tab: b,
            snapshot: false
        })
    );
    assert!(
        !w.web
            .applied
            .iter()
            .any(|e| matches!(e, Effect::Navigate { .. }))
    );

    // The next wake loads the new page, with a view of its own (not the old one's kept state).
    let restored = w.web.restored.len();
    w.ui("tab.select", json!({ "id": b.0 }))?;
    assert_eq!(
        w.web.applied.last(),
        Some(&Effect::CreateView {
            tab: b,
            url: Some(c),
            private: false,
            share_store_with: None,
            store: StoreKey::World
        })
    );
    assert_eq!(
        w.web.restored.len(),
        restored,
        "no RestoreView of the old page"
    );
    assert_eq!(w.life(b)?, Life::Active);
    Ok(())
}

// ---- Task 14 fix round 1: the loading bit, and what a script may do to a private tab ----------

fn loading(w: &World, id: TabId) -> Res<bool> {
    Ok(w.tab(id)?.loading)
}

#[test]
fn wait_after_load_answers_immediately() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    // The page is loading from the moment its view is made, so a wait made now has to wait.
    assert!(loading(&w, a)?);
    let reply = w.pending(
        "tab.wait",
        json!({ "id": a.0, "timeout_ms": 5_000 }),
        Call::script(),
    )?;
    w.web_event(WebEvent::LoadFinished { tab: a })?;
    assert_eq!(w.answers(reply), [&Ok(Value::Null)]);
    assert!(!loading(&w, a)?);

    // The load has ended: the same call answers at once. `World::script` fails on a `Pending`,
    // and no timer is asked for, so nothing is left to fire.
    let applied = w.web.applied.len();
    let replies = w.host.replies.len();
    let out = w.script("tab.wait", json!({ "id": a.0, "timeout_ms": 5_000 }))?;
    assert_eq!(out, Value::Null);
    assert_eq!(w.web.applied.len(), applied, "no Timer emitted");
    assert_eq!(w.host.replies.len(), replies);
    Ok(())
}

#[test]
fn loading_follows_the_loads_the_web_engine_accepted() -> Res<()> {
    let mut w = World::new()?;
    // A blank page has nothing to load; a page does, from its first view.
    let blank = w.open(json!({}))?;
    assert!(!loading(&w, blank)?);
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    assert!(loading(&w, a)?);
    w.web_event(WebEvent::LoadFinished { tab: a })?;
    assert!(!loading(&w, a)?);

    // Every request for a load marks it, and `LoadFinished` ends it.
    for (id, params) in [
        ("tab.reload", json!({})),
        ("tab.back", json!({})),
        ("tab.forward", json!({})),
        ("tab.navigate", json!({ "url": "https://a.example/next" })),
    ] {
        w.ui(id, params)?;
        assert!(loading(&w, a)?, "{id}");
        w.web_event(WebEvent::LoadFinished { tab: a })?;
        assert!(!loading(&w, a)?, "{id}");
    }
    // The page navigates itself (a link, a redirect): that is a load too.
    w.web_event(WebEvent::Committed {
        tab: a,
        url: url("https://a.example/link")?,
    })?;
    assert!(loading(&w, a)?);
    w.web_event(WebEvent::LoadFinished { tab: a })?;
    assert!(!loading(&w, a)?);
    // Another tab's end of load is not this one's.
    w.ui("tab.reload", json!({}))?;
    w.web_event(WebEvent::LoadFinished { tab: blank })?;
    assert!(loading(&w, a)?);
    w.web_event(WebEvent::LoadFinished { tab: a })?;

    // A request the web engine refused is not a load.
    w.web.fail_next = Some(WebError::new("no"));
    w.ui("tab.reload", json!({}))?;
    assert!(!loading(&w, a)?);
    // A tab without a view is never loading, and a late `Committed` does not make it so.
    let b = w.open(json!({ "url": "https://b.example/", "background": true }))?;
    w.clock.set(SLEEP_AFTER);
    w.internal("tabs.tick", json!({}))?;
    assert_eq!(w.life(b)?, Life::Sleeping);
    assert!(!loading(&w, b)?);
    w.web_event(WebEvent::Committed {
        tab: b,
        url: url("https://b.example/late")?,
    })?;
    assert!(!loading(&w, b)?);
    Ok(())
}

#[test]
fn loading_starts_with_a_wake_and_ends_with_the_view() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let b = w.open(json!({ "url": "https://b.example/", "background": true }))?;
    w.web_event(WebEvent::LoadFinished { tab: a })?;
    w.web_event(WebEvent::LoadFinished { tab: b })?;
    w.clock.set(SLEEP_AFTER);
    w.internal("tabs.tick", json!({}))?;
    assert_eq!(w.life(b)?, Life::Sleeping);
    // A sleeping tab has no page to wait for.
    assert_eq!(
        code(w.script("tab.wait", json!({ "id": b.0, "timeout_ms": 1000 })))?,
        ErrorCode::Unavailable
    );
    // Selected: its state is restored, which loads the page again.
    w.ui("tab.select", json!({ "id": b.0 }))?;
    assert_eq!(w.web.applied.last(), Some(&Effect::RestoreView { tab: b }));
    assert!(loading(&w, b)?);
    w.web_event(WebEvent::LoadFinished { tab: b })?;

    // A view that goes while its page loads takes the loading with it.
    w.ui("tab.reload", json!({ "id": b.0 }))?;
    assert!(loading(&w, b)?);
    w.ui("tab.select", json!({ "id": a.0 }))?;
    w.clock.set(2 * SLEEP_AFTER);
    w.internal("tabs.tick", json!({}))?;
    assert_eq!(w.life(b)?, Life::Sleeping);
    assert!(!loading(&w, b)?);

    // A record gets its view, and so its load, when it is selected.
    let urls = pages(2);
    let mut r = World::new()?;
    r.restore(&unpinned(&urls), Some(0))?;
    assert!(loading(&r, TabId(1))?);
    assert!(!loading(&r, TabId(2))?);
    r.ui("tab.select", json!({ "id": 2 }))?;
    assert!(loading(&r, TabId(2))?);
    Ok(())
}

#[test]
fn a_crash_ends_the_load_it_interrupted() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let b = w.open(json!({ "url": "https://b.example/", "background": true }))?;
    assert!(loading(&w, a)? && loading(&w, b)?);
    // Off screen: the view goes, and the load with it.
    w.crash(b)?;
    assert!(!loading(&w, b)?);
    // On screen, the first time: the page reloads, which is a load again.
    w.crash(a)?;
    assert!(loading(&w, a)?);
    w.web_event(WebEvent::LoadFinished { tab: a })?;
    assert!(!loading(&w, a)?);
    // Twice: no view, no load.
    w.crash(a)?;
    w.crash(a)?;
    assert_eq!(
        w.life(a)?,
        Life::Crashed {
            auto_reloaded: true
        }
    );
    assert!(!loading(&w, a)?);
    // The one automatic reload was refused by the web engine: the page is not loading.
    let c = w.open(json!({ "url": "https://c.example/" }))?;
    w.web.fail_next = Some(WebError::new("no"));
    w.crash(c)?;
    assert!(!loading(&w, c)?);
    Ok(())
}

#[test]
fn script_submit_with_private_selected_opens_bench_tab() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let p = w.open(json!({ "url": "https://private-marker.example/", "private": true }))?;
    assert_eq!(w.selected(), Some(p));
    let applied = w.web.applied.len();

    // The private tab is selected, but to a script it is not there: the page opens in a bench tab
    // and the private tab is not navigated, so its URL is not replaced and nothing is learned
    // from the way the call answers.
    let out = w.script("field.submit", json!({ "text": "example.com" }))?;
    let b: TabId = serde_json::from_value(out["id"].clone())?;
    assert_ne!(b, p);
    assert_ne!(b, a);
    assert_eq!(out["intent"], json!("go"));
    assert_eq!(w.tab(b)?.origin, TabOrigin::Bench);
    assert!(!w.tab(b)?.private);
    assert_eq!(w.tab(b)?.url, Some(url("https://example.com/")?));
    assert_eq!(
        w.selected(),
        Some(p),
        "a bench tab never takes the selection"
    );
    assert_eq!(w.tab(p)?.url, Some(url("https://private-marker.example/")?));
    assert_eq!(
        w.web.applied.get(applied..),
        Some(
            &[Effect::CreateView {
                tab: b,
                url: Some(url("https://example.com/")?),
                private: false,
                share_store_with: None,
                store: StoreKey::World
            }][..]
        )
    );

    // The window's field acts on the private tab it shows.
    w.ui("field.submit", json!({ "text": "https://shown.example/" }))?;
    assert_eq!(w.tab(p)?.url, Some(url("https://shown.example/")?));

    // In a test world a script drives whatever is selected, private or not.
    let mut t = World::test_world()?;
    let p = t.open(json!({ "url": "https://private-marker.example/", "private": true }))?;
    let out = t.script("field.submit", json!({ "text": "example.com" }))?;
    assert_eq!(out["id"], json!(p.0));
    assert_eq!(t.tab(p)?.url, Some(url("https://example.com/")?));
    Ok(())
}

#[test]
fn script_submit_private_refused_on_real_world() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let applied = w.web.applied.len();
    let e = w
        .script(
            "field.submit",
            json!({ "text": "example.com", "private": true }),
        )
        .err()
        .ok_or("expected an error")?;
    assert_eq!(e.code, ErrorCode::Unavailable);
    assert_eq!(e.message, "private tabs are not scriptable here");
    assert_eq!(w.ids(), [a.0]);
    assert_eq!(w.web.applied.len(), applied);
    // The window may.
    let out = w.ui(
        "field.submit",
        json!({ "text": "example.com", "private": true }),
    )?;
    let p: TabId = serde_json::from_value(out["id"].clone())?;
    assert!(w.tab(p)?.private);

    // In a test world a script may: a private bench tab, never selected.
    let mut t = World::test_world()?;
    let a = t.open(json!({ "url": "https://a.example/" }))?;
    let out = t.script(
        "field.submit",
        json!({ "text": "example.com", "private": true }),
    )?;
    let p: TabId = serde_json::from_value(out["id"].clone())?;
    assert!(t.tab(p)?.private);
    assert_eq!(t.tab(p)?.origin, TabOrigin::Bench);
    assert_eq!(t.selected(), Some(a));
    Ok(())
}

#[test]
fn script_target_ignores_private_selected() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let p = w.open(json!({ "url": "https://private-marker.example/", "private": true }))?;
    assert_eq!(w.selected(), Some(p));
    let applied = w.web.applied.len();
    let persisted = w.host.persisted.len();

    // Without an id a command means "the selected tab", which a script must not reach when it is
    // private: as if no tab were selected.
    for (id, params) in [
        ("tab.navigate", json!({ "url": "https://evil.example/" })),
        ("tab.reload", json!({})),
        ("tab.back", json!({})),
        ("tab.forward", json!({})),
        ("tab.close", json!({})),
    ] {
        assert_eq!(code(w.script(id, params))?, ErrorCode::NotFound, "{id}");
    }
    assert_eq!(w.ids(), [a.0, p.0]);
    assert_eq!(w.tab(p)?.url, Some(url("https://private-marker.example/")?));
    assert_eq!(w.web.applied.len(), applied);
    assert_eq!(w.host.persisted.len(), persisted);

    // The window still acts on it.
    w.ui("tab.reload", json!({}))?;
    assert_eq!(w.web.applied.last(), Some(&Effect::Reload { tab: p }));
    // And a script names a normal tab by its id as before.
    w.script("tab.reload", json!({ "id": a.0 }))?;
    assert_eq!(w.web.applied.last(), Some(&Effect::Reload { tab: a }));

    // In a test world there is no such rule.
    let mut t = World::test_world()?;
    let p = t.open(json!({ "url": "https://private-marker.example/", "private": true }))?;
    t.script("tab.reload", json!({}))?;
    assert_eq!(t.web.applied.last(), Some(&Effect::Reload { tab: p }));
    Ok(())
}

#[test]
fn script_cannot_name_private_tab_by_id() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let p = w.open(json!({ "url": "https://private-marker.example/", "private": true }))?;
    w.ui("tab.select", json!({ "id": a.0 }))?;
    assert_eq!(w.life(p)?, Life::Background);
    let ids = w.ids();
    let applied = w.web.applied.len();
    let persisted = w.host.persisted.len();

    // A private tab does not exist for a script on a real world, selected or not: every command
    // that names a tab says `NotFound`, as it does for an id that was never used.
    for (id, params) in [
        ("tab.close", json!({ "id": p.0 })),
        ("tab.select", json!({ "id": p.0 })),
        ("tab.move", json!({ "id": p.0, "to": 0 })),
        ("tab.pin", json!({ "id": p.0, "pinned": true })),
        ("tab.reload", json!({ "id": p.0 })),
        ("tab.back", json!({ "id": p.0 })),
        ("tab.forward", json!({ "id": p.0 })),
        (
            "tab.navigate",
            json!({ "id": p.0, "url": "https://evil.example/" }),
        ),
    ] {
        let e = w.script(id, params).err().ok_or("expected an error")?;
        assert_eq!(e.code, ErrorCode::NotFound, "{id}");
        // The same words as for a tab that is not there.
        let ghost = w
            .script(id, {
                let mut params = json!({ "id": 99 });
                if id == "tab.move" {
                    params["to"] = json!(0);
                }
                if id == "tab.pin" {
                    params["pinned"] = json!(true);
                }
                if id == "tab.navigate" {
                    params["url"] = json!("https://evil.example/");
                }
                params
            })
            .err()
            .ok_or("expected an error")?;
        assert_eq!(
            e.message.replace(&p.0.to_string(), "N"),
            ghost.message.replace("99", "N")
        );
    }
    assert_eq!(w.ids(), ids);
    assert_eq!(w.selected(), Some(a));
    assert!(!w.tab(p)?.pinned);
    assert_eq!(w.tab(p)?.url, Some(url("https://private-marker.example/")?));
    assert_eq!(w.web.applied.len(), applied);
    assert_eq!(w.host.persisted.len(), persisted);

    // The window names it as ever, and a script names a normal tab.
    w.ui("tab.reload", json!({ "id": p.0 }))?;
    assert_eq!(w.web.applied.last(), Some(&Effect::Reload { tab: p }));
    w.script("tab.reload", json!({ "id": a.0 }))?;
    assert_eq!(w.web.applied.last(), Some(&Effect::Reload { tab: a }));

    // In a test world a script names whatever it likes.
    let mut t = World::test_world()?;
    t.open(json!({ "url": "https://a.example/" }))?;
    let p = t.open(json!({ "url": "https://private-marker.example/", "private": true }))?;
    t.script("tab.reload", json!({ "id": p.0 }))?;
    assert_eq!(t.web.applied.last(), Some(&Effect::Reload { tab: p }));
    t.script("tab.select", json!({ "id": p.0 }))?;
    t.script("tab.close", json!({ "id": p.0 }))?;
    Ok(())
}

#[test]
fn script_select_steps_skip_private_tabs() -> Res<()> {
    // Strip: a, p1 (private), b, p2 (private), c, p3 (private).
    let mut w = World::new()?;
    let mut ids = Vec::new();
    for (name, private) in [
        ("a", false),
        ("p1", true),
        ("b", false),
        ("p2", true),
        ("c", false),
        ("p3", true),
    ] {
        ids.push(w.open(json!({ "url": format!("https://{name}.example/"), "private": private }))?);
    }
    let [a, p1, b, p2, c, p3] = ids[..] else {
        return Err("six tabs".into());
    };
    assert_eq!(w.ids(), [a.0, p1.0, b.0, p2.0, c.0, p3.0]);
    let step = |w: &mut World, id: &str, params: Value| -> Res<Option<TabId>> {
        let out = w.script(id, params)?;
        Ok(serde_json::from_value(out)?)
    };
    let private = [p1, p2, p3];

    // From b: the next and the previous visible tab, never a private one.
    w.ui("tab.select", json!({ "id": b.0 }))?;
    assert_eq!(step(&mut w, "tab.selectNext", json!({}))?, Some(c));
    assert_eq!(w.selected(), Some(c));
    // c is the last visible tab: it wraps to the first, over p3.
    assert_eq!(step(&mut w, "tab.selectNext", json!({}))?, Some(a));
    assert_eq!(step(&mut w, "tab.selectNext", json!({}))?, Some(b));
    assert_eq!(step(&mut w, "tab.selectPrev", json!({}))?, Some(a));
    assert_eq!(step(&mut w, "tab.selectPrev", json!({}))?, Some(c));
    assert_eq!(step(&mut w, "tab.selectPrev", json!({}))?, Some(b));

    // The keys count the visible tabs only: 1, 2, 3 are a, b, c; 9 is the last visible one.
    for (index, want) in [
        (1, Some(a)),
        (2, Some(b)),
        (3, Some(c)),
        (4, None),
        (9, Some(c)),
        (0, None),
    ] {
        assert_eq!(
            step(&mut w, "tab.selectIndex", json!({ "index": index }))?,
            want,
            "index {index}"
        );
        if let Some(id) = want {
            assert_eq!(w.selected(), Some(id));
        }
    }
    assert!(w.selected().is_some_and(|id| !private.contains(&id)));

    // With a private tab selected (the person is in it), a script steps as if nothing were: it
    // lands on the first or the last visible tab, and never learns which tab was selected.
    w.ui("tab.select", json!({ "id": p2.0 }))?;
    assert_eq!(step(&mut w, "tab.selectNext", json!({}))?, Some(a));
    w.ui("tab.select", json!({ "id": p2.0 }))?;
    assert_eq!(step(&mut w, "tab.selectPrev", json!({}))?, Some(c));

    // The window's steps are unchanged: they go through every tab.
    w.ui("tab.select", json!({ "id": b.0 }))?;
    let out = w.ui("tab.selectNext", json!({}))?;
    assert_eq!(out, json!(p2.0));
    assert_eq!(w.selected(), Some(p2));
    let out = w.ui("tab.selectIndex", json!({ "index": 2 }))?;
    assert_eq!(out, json!(p1.0));
    let out = w.ui("tab.selectIndex", json!({ "index": 9 }))?;
    assert_eq!(out, json!(p3.0));

    // A test world has no such rule.
    let mut t = World::test_world()?;
    let x = t.open(json!({ "url": "https://x.example/" }))?;
    let q = t.open(json!({ "url": "https://q.example/", "private": true }))?;
    t.ui("tab.select", json!({ "id": x.0 }))?;
    assert_eq!(step(&mut t, "tab.selectNext", json!({}))?, Some(q));
    Ok(())
}

/// A strip of seven tabs, the private ones interleaved: a, p1, b, p2, c, p3, d. Returns the world
/// and the ids in that order.
fn interleaved() -> Res<(World, [TabId; 7])> {
    let mut w = World::new()?;
    let mut ids = Vec::new();
    for (name, private) in [
        ("a", false),
        ("p1", true),
        ("b", false),
        ("p2", true),
        ("c", false),
        ("p3", true),
        ("d", false),
    ] {
        ids.push(w.open(json!({ "url": format!("https://{name}.example/"), "private": private }))?);
    }
    let ids: [TabId; 7] = ids.try_into().map_err(|_| "seven tabs")?;
    assert_eq!(w.ids(), ids.map(|t| t.0));
    Ok((w, ids))
}

/// The ids of the tabs of `w` that are not private, in strip order: what a script on a real world
/// sees.
fn visible_ids(w: &World) -> Vec<u64> {
    w.state()
        .strip
        .tabs
        .iter()
        .filter(|t| !t.private)
        .map(|t| t.id.0)
        .collect()
}

/// A script's `tab.move` on a real world counts the tabs that are not private only, for the tab and
/// for the place it goes to (F6, R4); the window and test worlds count every tab.
#[test]
fn script_move_uses_visible_strip() -> Res<()> {
    // Each row: the tab moved, the `to` a script sends, the order a script sees afterwards, and
    // the whole strip (private tabs among them) as the window sees it. A tab lands right before
    // the visible tab that follows it (right after the last one when it goes to the end), and a
    // move that changes nothing a script can see changes nothing at all.
    let rows: [(usize, usize, [usize; 4], [usize; 7]); 8] = [
        // c first: before a.
        (4, 0, [4, 0, 2, 6], [4, 0, 1, 2, 3, 5, 6]),
        // a to index 2: before d (not before p2 or c, which a count of every tab would give).
        (0, 2, [2, 4, 0, 6], [1, 2, 3, 4, 5, 0, 6]),
        // a to the end, by its own index and by one far past the end.
        (0, 3, [2, 4, 6, 0], [1, 2, 3, 4, 5, 6, 0]),
        (0, 99, [2, 4, 6, 0], [1, 2, 3, 4, 5, 6, 0]),
        // d first.
        (6, 0, [6, 0, 2, 4], [6, 0, 1, 2, 3, 4, 5]),
        // b to the second place, where it is: nothing moves, not even past a private tab.
        (2, 1, [0, 2, 4, 6], [0, 1, 2, 3, 4, 5, 6]),
        // a to the first place, where it is.
        (0, 0, [0, 2, 4, 6], [0, 1, 2, 3, 4, 5, 6]),
        // c to the second place: right before b.
        (4, 1, [0, 4, 2, 6], [0, 1, 4, 2, 3, 5, 6]),
    ];
    for (moved, to, want_visible, want_all) in rows {
        let (mut w, ids) = interleaved()?;
        let persisted = w.host.persisted.len();
        w.script("tab.move", json!({ "id": ids[moved].0, "to": to }))?;
        let seen: Vec<u64> = visible_ids(&w);
        assert_eq!(
            seen,
            want_visible.map(|i| ids[i].0),
            "moved {moved} to {to}: the order a script sees"
        );
        assert_eq!(
            w.ids(),
            want_all.map(|i| ids[i].0),
            "moved {moved} to {to}: the whole strip"
        );
        if seen == [ids[0].0, ids[2].0, ids[4].0, ids[6].0] {
            assert_eq!(w.host.persisted.len(), persisted, "a no-op wrote something");
        }
    }

    // A private tab is not there for a script, as a tab that was never there is not: the same
    // words, nothing moves, nothing is written.
    let (mut w, ids) = interleaved()?;
    let before = w.ids();
    let persisted = w.host.persisted.len();
    let ghost = w
        .script("tab.move", json!({ "id": 99, "to": 0 }))
        .err()
        .ok_or("expected an error")?;
    for private in [ids[1], ids[3], ids[5]] {
        let e = w
            .script("tab.move", json!({ "id": private.0, "to": 0 }))
            .err()
            .ok_or("expected an error")?;
        assert_eq!(e.code, ErrorCode::NotFound);
        assert_eq!(
            e.message.replace(&private.0.to_string(), "N"),
            ghost.message.replace("99", "N")
        );
    }
    assert_eq!(w.ids(), before);
    assert_eq!(w.host.persisted.len(), persisted);

    // Pinned tabs, private ones among them: a pinned tab stays among the pins and an unpinned one
    // after them, as the visible strip says. Strip: P (pinned, private), A (pinned), x, q
    // (private), y.
    let mut w = World::new()?;
    let mut ids = Vec::new();
    for (name, private) in [
        ("P", true),
        ("A", false),
        ("x", false),
        ("q", true),
        ("y", false),
    ] {
        ids.push(w.open(json!({ "url": format!("https://{name}.example/"), "private": private }))?);
    }
    let [pp, a, x, q, y] = ids[..] else {
        return Err("five tabs".into());
    };
    w.ui("tab.pin", json!({ "id": pp.0, "pinned": true }))?;
    w.ui("tab.pin", json!({ "id": a.0, "pinned": true }))?;
    assert_eq!(w.ids(), [pp.0, a.0, x.0, q.0, y.0]);
    // y to the first place: it is not pinned, so it stays after the visible pin A: before x.
    w.script("tab.move", json!({ "id": y.0, "to": 0 }))?;
    assert_eq!(w.ids(), [pp.0, a.0, y.0, x.0, q.0]);
    assert_eq!(visible_ids(&w), [a.0, y.0, x.0]);
    // Again: y is first among the visible unpinned tabs already, and the visible pin is not a place
    // it may take, so nothing moves and nothing is written.
    let persisted = w.host.persisted.len();
    w.script("tab.move", json!({ "id": y.0, "to": 0 }))?;
    assert_eq!(w.ids(), [pp.0, a.0, y.0, x.0, q.0]);
    assert_eq!(w.host.persisted.len(), persisted);
    // A to the end: it is pinned, so it stays first among the visible tabs, where it is.
    let persisted = w.host.persisted.len();
    w.script("tab.move", json!({ "id": a.0, "to": 9 }))?;
    assert_eq!(w.ids(), [pp.0, a.0, y.0, x.0, q.0]);
    assert_eq!(w.host.persisted.len(), persisted);

    // The window counts every tab, as ever: `to` is an index in the whole strip.
    let (mut w, ids) = interleaved()?;
    w.ui("tab.move", json!({ "id": ids[0].0, "to": 2 }))?;
    assert_eq!(
        w.ids(),
        [ids[1], ids[2], ids[0], ids[3], ids[4], ids[5], ids[6]].map(|t| t.0)
    );
    // So does a script in a test world, which sees the private tabs.
    let mut t = World::test_world()?;
    let mut tids = Vec::new();
    for (name, private) in [("a", false), ("p", true), ("b", false)] {
        tids.push(
            t.open(json!({ "url": format!("https://{name}.example/"), "private": private }))?,
        );
    }
    t.script("tab.move", json!({ "id": tids[0].0, "to": 1 }))?;
    assert_eq!(t.ids(), [tids[1], tids[0], tids[2]].map(|i| i.0));
    Ok(())
}

#[test]
fn script_submit_with_no_tab_opens_unselected_bench_tab() -> Res<()> {
    let mut w = World::new()?;
    assert_eq!(w.selected(), None);
    let out = w.script("field.submit", json!({ "text": "rust lifetimes" }))?;
    let b: TabId = serde_json::from_value(out["id"].clone())?;
    assert_eq!(out["intent"], json!("search"));
    assert_eq!(w.tab(b)?.origin, TabOrigin::Bench);
    assert_eq!(
        w.tab(b)?.url,
        Some(url("https://duckduckgo.com/?q=rust+lifetimes")?)
    );
    // Never selected, so it holds a view in the background (R1) and is not in the session.
    assert_eq!(w.selected(), None);
    assert_eq!(w.life(b)?, Life::Background);
    assert!(w.host.persisted.iter().all(|r| match r {
        Record::Session(doc) => doc.tabs.is_empty(),
        _ => true,
    }));
    Ok(())
}

/// F7: what a script on a real world is told it may call does not include the commands that are for
/// test worlds only (they refuse at call time anyway); a test world lists them.
#[test]
fn script_listing_omits_test_world_only_commands_on_a_real_world() -> Res<()> {
    let registry = Registry::build(cmds::all())?;
    let real = World::new()?;
    let test = World::test_world()?;
    // The commands that are for test worlds only, found by what they say on a real world (the one
    // thing they all have in common), not by their names.
    let for_tests: Vec<&str> = registry
        .iter()
        .filter(|s| {
            s.is_available(real.state())
                .err()
                .is_some_and(|why| why.message == "only in a test world")
        })
        .map(|s| s.id())
        .collect();
    assert!(
        for_tests.len() >= 14,
        "the ForTest commands were not found: {for_tests:?}"
    );
    // The naming convention holds the other way too: nothing named ForTest escapes the list.
    for s in registry.iter() {
        assert_eq!(
            s.id().ends_with("ForTest"),
            for_tests.contains(&s.id()),
            "{}",
            s.id()
        );
    }
    let on_real = real.engine.list(Surface::Script);
    let on_test = test.engine.list(Surface::Script);
    for id in &for_tests {
        assert!(!on_real.contains(id), "{id} is listed on a real world");
        assert!(on_test.contains(id), "{id} is not listed on a test world");
    }
    // Nothing else goes missing: the real world's list is the test world's less those, in order.
    let kept: Vec<&str> = on_test
        .iter()
        .copied()
        .filter(|id| !for_tests.contains(id))
        .collect();
    assert_eq!(on_real, kept);
    assert!(on_real.contains(&"page.text") && on_real.contains(&"window.probe"));
    // The window's and the engine's own lists are not touched by it.
    assert_eq!(real.engine.list(Surface::Ui), test.engine.list(Surface::Ui));
    assert_eq!(
        real.engine.list(Surface::Internal),
        test.engine.list(Surface::Internal)
    );
    Ok(())
}

// ---- the registry -----------------------------------------------------------------------------

/// The commands of Tasks 13 and 14, with the surfaces each one is on.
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
    // P3d round 2: the Tabs menu's own commands, for the window only.
    ("tab.duplicate", &[Surface::Ui]),
    ("tab.copyAddress", &[Surface::Ui]),
    ("tab.copyCleanLink", &[Surface::Ui]),
    ("tab.closeOthers", &[Surface::Ui]),
    ("page.zoom", &[Surface::Ui]),
    ("zoom.remove", &[Surface::Ui]),
    ("zoom.clear", &[Surface::Ui]),
    ("page.editing", &[Surface::Ui]),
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
    ("window.toggleSidebar", &[Surface::Ui]),
    ("window.setSidebarWidth", &[Surface::Ui]),
    ("window.setNewTab", &[Surface::Ui]),
    ("window.probe", &[Surface::Script]),
    ("window.resizeForTest", &[Surface::Script]),
    ("session.restore", &[Surface::Internal]),
    // P5 S3: profiles, behind the `spaces` flag.
    ("profile.new", &[Surface::Ui, Surface::Script]),
    ("profile.rename", &[Surface::Ui, Surface::Script]),
    ("profile.switch", &[Surface::Ui, Surface::Script]),
    ("profile.delete", &[Surface::Ui, Surface::Script]),
    // Task 14.
    ("field.focus", &[Surface::Ui]),
    ("field.suggest", &[Surface::Ui, Surface::Script]),
    ("field.submit", &[Surface::Ui, Surface::Script]),
    ("shield.pause", &[Surface::Ui]),
    ("shield.install", &[Surface::Internal]),
    ("page.text", &[Surface::Script]),
    ("page.screenshot", &[Surface::Script]),
    ("tab.wait", &[Surface::Script]),
    ("page.open", &[Surface::Ui]),
    // P3 Task 3.
    ("tab.gestureForTest", &[Surface::Script]),
    ("popup.open", &[Surface::Ui]),
    ("popup.allowSite", &[Surface::Ui]),
    // P3 Task 4.
    ("dialog.answer", &[Surface::Ui]),
    ("dialog.answerForTest", &[Surface::Script]),
    // P3 Task 5.
    ("download.pause", &[Surface::Ui]),
    ("download.resume", &[Surface::Ui]),
    ("download.cancel", &[Surface::Ui]),
    ("download.keep", &[Surface::Ui]),
    ("download.openInEdge", &[Surface::Ui]),
    ("download.reveal", &[Surface::Ui]),
    ("download.remove", &[Surface::Ui]),
    ("download.clear", &[Surface::Ui]),
    ("download.startForTest", &[Surface::Script]),
    // P3 Task 6.
    ("history.search", &[Surface::Ui]),
    ("history.remove", &[Surface::Ui]),
    ("history.clear", &[Surface::Ui]),
    // #8.
    ("data.clear", &[Surface::Ui]),
    // P3 Task 7.
    ("bookmark.add", &[Surface::Ui]),
    ("bookmark.edit", &[Surface::Ui]),
    ("bookmark.move", &[Surface::Ui]),
    ("bookmark.rename", &[Surface::Ui]),
    ("bookmark.remove", &[Surface::Ui]),
    ("bookmark.newFolder", &[Surface::Ui]),
    ("bookmark.import", &[Surface::Ui]),
    ("bookmark.export", &[Surface::Ui]),
    // P3 Task 8.
    ("settings.set", &[Surface::Ui]),
    // P3 Task 9.
    ("page.find", &[Surface::Ui, Surface::Script]),
    ("page.findEnd", &[Surface::Ui, Surface::Script]),
    // P3 Task 11: the bench's way to the window's three commands, in test worlds only.
    ("bookmark.addForTest", &[Surface::Script]),
    ("history.clearForTest", &[Surface::Script]),
    ("settings.setForTest", &[Surface::Script]),
    // P3 Task 12: reading mode. `reader.finish` is the engine's own, run on the page's answer.
    ("reader.toggle", &[Surface::Ui]),
    ("reader.toggleForTest", &[Surface::Script]),
    ("reader.finish", &[Surface::Internal]),
    // P3 Task 13: hide anything. `curtain.finish` and `curtain.sync` are the engine's own;
    // `curtain.hideForTest` is the bench's way to the picker's answer, in test worlds only.
    ("curtain.pick", &[Surface::Ui]),
    ("curtain.finish", &[Surface::Internal]),
    ("curtain.list", &[Surface::Ui]),
    ("curtain.remove", &[Surface::Ui]),
    ("curtain.sync", &[Surface::Internal]),
    ("curtain.hideForTest", &[Surface::Script]),
    // P3 Task 14: picture in picture. `pip.finish` and `pip.leave` are the engine's own;
    // `pip.toggleForTest` is the bench's way to the press, in test worlds only.
    ("pip.toggle", &[Surface::Ui]),
    ("pip.toggleForTest", &[Surface::Script]),
    ("pip.finish", &[Surface::Internal]),
    ("pip.leave", &[Surface::Internal]),
    // #114: the engine asks a page that left the screen what it holds.
    ("tab.askLiveWork", &[Surface::Internal]),
    ("tab.stopCapture", &[Surface::Ui]),
    // P3 Task 15: the signed updater. `update.start`, `update.check` and `update.finish` are the
    // engine's own; the two ForTest presses are the bench's way to the buttons, in test worlds only.
    ("update.start", &[Surface::Internal]),
    ("update.check", &[Surface::Internal]),
    ("update.checkNow", &[Surface::Ui]),
    ("update.checkForTest", &[Surface::Script]),
    ("update.install", &[Surface::Ui]),
    ("update.installForTest", &[Surface::Script]),
    ("update.finish", &[Surface::Internal]),
    // P5: spaces, behind the `spaces` flag: the window and the script socket both.
    ("space.new", &[Surface::Ui, Surface::Script]),
    ("space.rename", &[Surface::Ui, Surface::Script]),
    ("space.setIcon", &[Surface::Ui, Surface::Script]),
    ("space.setAccent", &[Surface::Ui, Surface::Script]),
    ("space.move", &[Surface::Ui, Surface::Script]),
    ("space.delete", &[Surface::Ui, Surface::Script]),
    ("space.enter", &[Surface::Ui, Surface::Script]),
    ("space.enterIndex", &[Surface::Ui, Surface::Script]),
    ("space.next", &[Surface::Ui, Surface::Script]),
    ("space.prev", &[Surface::Ui, Surface::Script]),
    ("tab.moveToSpace", &[Surface::Ui, Surface::Script]),
    // P3e: page tools and menu parity. The page tools and the two clipboard or panel ones are the
    // window's only; Stop and Rename are the bench's too.
    ("page.print", &[Surface::Ui]),
    ("page.exportPdf", &[Surface::Ui]),
    ("page.savePage", &[Surface::Ui]),
    ("page.share", &[Surface::Ui]),
    ("page.inspect", &[Surface::Ui]),
    ("tab.stop", &[Surface::Ui, Surface::Script]),
    ("tab.stopSound", &[Surface::Ui]),
    ("tab.mute", &[Surface::Ui, Surface::Script]),
    ("tab.copyMarkdownLink", &[Surface::Ui]),
    ("tab.rename", &[Surface::Ui, Surface::Script]),
    // P4: passwords, behind the `passwords` flag. Never on the script surface (R3): the window's,
    // and four the engine's own (the app's answers to vault effects).
    ("vault.fill", &[Surface::Ui]),
    ("vault.closeOffer", &[Surface::Ui]),
    ("vault.answerPrompt", &[Surface::Ui]),
    ("vault.removeNever", &[Surface::Ui]),
    ("vault.load", &[Surface::Ui]),
    ("vault.reveal", &[Surface::Ui]),
    ("vault.copyPassword", &[Surface::Ui]),
    ("vault.copyUsername", &[Surface::Ui]),
    ("vault.add", &[Surface::Ui]),
    ("vault.edit", &[Surface::Ui]),
    ("vault.delete", &[Surface::Ui]),
    ("vault.import", &[Surface::Ui]),
    ("vault.indexLoaded", &[Surface::Internal]),
    ("vault.compared", &[Surface::Internal]),
    ("vault.imported", &[Surface::Internal]),
    ("vault.expire", &[Surface::Internal]),
    // #28: split view, with the `split_view` flag: the window and the script socket both.
    ("split.open", &[Surface::Ui, Surface::Script]),
    ("split.join", &[Surface::Ui, Surface::Script]),
    ("split.focus", &[Surface::Ui, Surface::Script]),
    ("split.swap", &[Surface::Ui, Surface::Script]),
    ("split.rotate", &[Surface::Ui, Surface::Script]),
    ("split.separate", &[Surface::Ui, Surface::Script]),
    ("split.closeBoth", &[Surface::Ui, Surface::Script]),
    ("split.resize", &[Surface::Ui, Surface::Script]),
    // #29: several windows, behind the `several_windows` flag.
    ("window.new", &[Surface::Ui, Surface::Script]),
    ("window.focus", &[Surface::Ui, Surface::Script]),
    ("window.close", &[Surface::Ui, Surface::Script]),
    ("window.reopen", &[Surface::Ui]),
    ("window.list", &[Surface::Script]),
    ("window.setFrame", &[Surface::Ui]),
    ("tab.moveToWindow", &[Surface::Ui, Surface::Script]),
    // ADR-009 (emblem-mcp v2): `agent.*` commands are SCRIPT-only.
    ("agent.capabilities", &[Surface::Script]),
    ("agent.requestSession", &[Surface::Script]),
    ("agent.requestOrigin", &[Surface::Script]),
    ("agent.snapshot", &[Surface::Script]),
    ("agent.act", &[Surface::Script]),
    ("agent.fillForm", &[Surface::Script]),
    ("agent.waitFor", &[Surface::Script]),
    ("agent.handleDialog", &[Surface::Script]),
    ("agent.findRefs", &[Surface::Script]),
    ("agent.consoleMessages", &[Surface::Script]),
    ("agent.networkRequests", &[Surface::Script]),
    ("agent.networkRequest", &[Surface::Script]),
    ("agent.enableShim", &[Surface::Script]),
    ("agent.storage", &[Surface::Script]),
    ("agent.pageInfo", &[Surface::Script]),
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
    assert_eq!(registry.len(), 168);
    let probe = registry.get("window.probe").ok_or("no probe")?;
    assert_eq!(probe.kind(), emblem_engine::Kind::Query);
    Ok(())
}

/// #28: with the `split_view` flag off every split command answers `Unavailable` and says
/// where the switch is, and changes nothing; with it on each is past the flag: without a pair on
/// screen every one but `split.open` says so, and `split.open` makes one. (The behaviour itself:
/// `tests/split.rs`.)
#[test]
fn split_commands_are_unavailable_until_the_flag_is_on() -> Res<()> {
    let calls = [
        ("split.open", json!({})),
        ("split.open", json!({ "tab": 1 })),
        (
            "split.join",
            json!({ "tab": 1, "with": 2, "side": "right" }),
        ),
        ("split.focus", json!({ "side": "left" })),
        ("split.focus", json!({ "side": "right" })),
        ("split.focus", json!({ "side": "other" })),
        ("split.swap", json!({})),
        ("split.rotate", json!({})),
        ("split.separate", json!({})),
        ("split.closeBoth", json!({})),
        ("split.resize", json!({ "permille": 300 })),
    ];
    let mut w = World::test_world()?;
    w.restore(&unpinned(&pages(2)), Some(0))?;
    w.ui(
        "settings.set",
        json!({ "key": "flags.split_view", "value": false }),
    )?;
    let before = w.state().strip.clone();
    for (id, params) in &calls {
        for got in [w.ui(id, params.clone()), w.script(id, params.clone())] {
            let err = got
                .err()
                .ok_or_else(|| format!("{id} ran with the flag off"))?;
            assert_eq!(err.code, ErrorCode::Unavailable, "{id}");
            assert_eq!(
                err.message, "Turn on Split view in Settings > Tabs.",
                "{id}"
            );
        }
    }
    assert_eq!(w.state().strip, before, "nothing changed");
    w.ui(
        "settings.set",
        json!({ "key": "flags.split_view", "value": true }),
    )?;
    for (id, params) in calls
        .iter()
        .filter(|(id, _)| !matches!(*id, "split.open" | "split.join"))
    {
        for got in [w.ui(id, params.clone()), w.script(id, params.clone())] {
            let err = got.err().ok_or_else(|| format!("{id} ran with no pair"))?;
            assert_eq!(err.code, ErrorCode::Unavailable, "{id}");
            assert_eq!(err.message, cmds::NO_SPLIT_MESSAGE, "{id}");
        }
    }
    assert!(w.state().strip.splits.is_empty());
    let shown = w.ui("split.open", json!({}))?;
    assert_eq!(w.state().strip.splits.len(), 1);
    assert_eq!(shown["focused"], json!(w.selected().map(|t| t.0)));
    Ok(())
}

/// ADR-010 (Phase 3a): on the real profile a call from an approved agent session is checked
/// against its mode before anything of the command runs, through `Engine::execute` itself: a mode
/// too weak, or a command outside the agent allow-list, is refused with a sentence naming why.
/// With Settings › Agent access off, a grant opens nothing (3c-i). A test world is ADR-009's and untouched by the grant.
#[test]
fn an_agent_sessions_mode_gates_its_calls_on_the_real_profile() -> Res<()> {
    use emblem_engine::agent_access::{AgentGrant, AgentMode};
    let observe = || Call::script_for_agent(AgentGrant::approved(7, AgentMode::Observe));
    let act = || Call::script_for_agent(AgentGrant::approved(7, AgentMode::Act));

    let mut w = World::new()?; // the real profile
    // Agent access off (3c-i): a grant the app still holds opens nothing.
    let err = w
        .exec("agent.snapshot", json!({ "id": 1 }), observe())
        .expect_err("agent access is off");
    assert_eq!(err.code, ErrorCode::Unavailable);
    assert_eq!(err.message, cmds::AGENT_TEST_WORLD_ONLY);
    w.ui(
        "settings.set",
        json!({ "key": "agent_access", "value": true }),
    )?;
    // Observe may not act, may not read bodies, may not change settings: refused by the gate.
    for (id, params, needs) in [
        (
            "agent.act",
            json!({ "id": 1, "ref_id": "e1", "action": "click" }),
            "act",
        ),
        (
            "tab.navigate",
            json!({ "id": 1, "url": "https://example.com/" }),
            "act",
        ),
        (
            "agent.networkRequest",
            json!({ "id": 1, "request_id": "r1" }),
            "dev",
        ),
    ] {
        let err = w.exec(id, params, observe()).expect_err(id);
        assert_eq!(err.code, ErrorCode::Unavailable, "{id}");
        assert!(
            err.message
                .contains(&format!("needs an agent session in {needs} mode")),
            "{id}: {}",
            err.message
        );
    }
    // Outside the allow-list: refused to every mode, whatever the command would do.
    for id in [
        "settings.setForTest",
        "tab.newPrivate",
        "history.clearForTest",
    ] {
        let err = w.exec(id, json!({}), act()).expect_err(id);
        assert!(
            err.message.contains("not available to agent sessions"),
            "{id}: {}",
            err.message
        );
    }
    // A read the mode allows passes the gate (there is no tab 1: the command's own answer).
    let err = w
        .exec("agent.snapshot", json!({ "id": 1 }), observe())
        .expect_err("no such tab");
    assert!(!err.message.contains("agent session"), "{}", err.message);
    assert_ne!(err.message, cmds::AGENT_TEST_WORLD_ONLY);
    // A script call without a grant needs a session.
    let err = w.script(
        "agent.act",
        json!({ "id": 1, "ref_id": "e1", "action": "click" }),
    );
    assert_eq!(
        err.map_err(|e| e.message).unwrap_err(),
        cmds::AGENT_NEEDS_SESSION
    );

    // A test world: a plain script call is untouched (no mode refusal). A grant there only comes
    // from a session the person approved (`approval: true`, 3c-ii) and is held to its mode.
    let mut t = World::test_world()?;
    let got = t.exec(
        "agent.act",
        json!({ "id": 1, "ref_id": "e1", "action": "click" }),
        Call::script(),
    );
    if let Err(e) = got {
        assert!(!e.message.contains("agent session"), "{}", e.message);
    }
    let err = t
        .exec(
            "agent.act",
            json!({ "id": 1, "ref_id": "e1", "action": "click" }),
            observe(),
        )
        .expect_err("observe cannot act");
    assert!(err.message.contains("act mode"), "{}", err.message);
    Ok(())
}

/// ADR-010 (Phase 3b): Settings › Agent access. Off, the real profile is as before. On, a script
/// call without an approved session can only start one (`agent.requestSession`, which waits for
/// the person, 3c) or read `agent.capabilities`; every other `agent.*` command needs a
/// session, and so does any other command while the socket is open only for agents. The person's
/// own script socket (`script_socket` on) is unchanged. A test world grants a session at once.
#[test]
fn agent_access_opens_only_the_session_start_on_the_real_profile() -> Res<()> {
    let act = json!({ "id": 1, "ref_id": "e1", "action": "click" });
    let ask = json!({ "client": "claude-code", "version": "2.1", "mode": "observe" });
    let mut w = World::new()?; // the real profile
    // Off: as before Phase 3.
    let off = w.script("agent.act", act.clone()).expect_err("off");
    assert_eq!(off.message, cmds::AGENT_TEST_WORLD_ONLY);
    // On.
    w.ui(
        "settings.set",
        json!({ "key": "agent_access", "value": true }),
    )?;
    let err = w.script("agent.act", act.clone()).expect_err("no session");
    assert_eq!(err.message, cmds::AGENT_NEEDS_SESSION);
    let err = w
        .script("agent.snapshot", json!({ "id": 1 }))
        .expect_err("no session");
    assert_eq!(err.message, cmds::AGENT_NEEDS_SESSION);
    // The socket is open only for agents: the person's commands need a session too.
    let err = w.script("tab.new", json!({})).expect_err("agents only");
    assert_eq!(err.message, cmds::AGENT_NEEDS_SESSION);
    // Starting a session: allowed to ask; it waits for the person (3c, below).
    let asked = w.pending("agent.requestSession", ask.clone(), Call::script())?;
    assert!(w.answers(asked).is_empty());
    let caps = w.script("agent.capabilities", json!({}))?;
    assert_eq!(caps["mode"], "real");
    // The person's own script socket on as well: their commands are as before.
    w.ui(
        "settings.set",
        json!({ "key": "script_socket", "value": true }),
    )?;
    assert!(w.script("tab.new", json!({})).is_ok());
    let err = w
        .script("agent.act", act)
        .expect_err("agent.* still needs a session");
    assert_eq!(err.message, cmds::AGENT_NEEDS_SESSION);

    // A test world: a session at once, in test mode.
    let mut t = World::test_world()?;
    let got = t.script("agent.requestSession", ask)?;
    assert_eq!(got["mode"], "test");
    let bad = t.script(
        "agent.requestSession",
        json!({ "client": "", "mode": "observe" }),
    );
    assert_eq!(bad.map_err(|e| e.code).unwrap_err(), ErrorCode::BadParams);
    Ok(())
}

/// The real profile with Settings › Agent access on.
fn agent_access_on() -> Res<World> {
    let mut w = World::new()?;
    w.ui(
        "settings.set",
        json!({ "key": "agent_access", "value": true }),
    )?;
    Ok(w)
}

/// The `AskAgentSession` effects the web engine (the app, in the real one) got, as
/// `(reply, client, version, mode, peer)`.
fn agent_asks(
    w: &World,
) -> Vec<(
    ReplyId,
    String,
    String,
    emblem_engine::agent_access::AgentMode,
    Option<Value>,
)> {
    w.web
        .applied
        .iter()
        .filter_map(|e| match e {
            Effect::AskAgentSession {
                reply,
                client,
                version,
                mode,
                peer,
            } => Some((*reply, client.clone(), version.clone(), *mode, peer.clone())),
            _ => None,
        })
        .collect()
}

/// ADR-010 decision 3 (Phase 3c-i): on the real profile `agent.requestSession` waits for the
/// person. The app is asked (`AskAgentSession`, with who asked and the mode), a 120 s timer is set
/// on the same reply, and the app's answer (`AgentSessionDecided`) resolves it: approved, a new
/// session id (never 0) in the mode the person chose, never stronger than asked; denied, or no
/// answer in time, `Unavailable`. An answer for a reply that is not waiting does nothing.
#[test]
fn agent_session_waits_for_the_person_on_the_real_profile() -> Res<()> {
    let mut w = agent_access_on()?;
    let ask = json!({
        "client": "claude-code",
        "version": "2.1",
        "mode": "act",
        "peer": { "pid": 42, "path": "/usr/local/bin/agent", "signing": "unsigned" },
    });
    let first = w.pending("agent.requestSession", ask.clone(), Call::script())?;
    assert!(
        w.answers(first).is_empty(),
        "nothing until the person answers"
    );
    assert_eq!(
        agent_asks(&w),
        vec![(
            first,
            "claude-code".to_owned(),
            "2.1".to_owned(),
            emblem_engine::agent_access::AgentMode::Act,
            Some(json!({ "pid": 42, "path": "/usr/local/bin/agent", "signing": "unsigned" })),
        )]
    );
    assert!(w.web.applied.contains(&Effect::Timer {
        after_ms: cmds::AGENT_SESSION_ASK_MS,
        reply: first,
    }));
    assert_eq!(cmds::AGENT_SESSION_ASK_MS, 120_000);

    // Approved, in a weaker mode than asked.
    w.web_event(WebEvent::AgentSessionDecided {
        reply: first,
        approved: Some(emblem_engine::agent_access::AgentMode::Observe),
        once: false,
        full: false,
        spaces: Vec::new(),
    })?;
    let got = w.answers(first);
    assert_eq!(got.len(), 1);
    let one = got[0].as_ref().map_err(|e| e.message.clone())?.clone();
    assert_eq!(one["mode"], "observe");
    let one_id = one["session"].as_u64().ok_or("no session id")?;
    assert!(one_id > 0, "a real session id is never 0");
    // The timer that comes later finds nothing waiting; a second answer does nothing either.
    w.web_event(WebEvent::TimerFired { reply: first })?;
    w.web_event(WebEvent::AgentSessionDecided {
        reply: first,
        approved: None,
        once: false,
        full: false,
        spaces: Vec::new(),
    })?;
    assert_eq!(w.answers(first).len(), 1);

    // Approved in a stronger mode than asked: the asked one is kept.
    let second = w.pending("agent.requestSession", ask.clone(), Call::script())?;
    w.web_event(WebEvent::AgentSessionDecided {
        reply: second,
        approved: Some(emblem_engine::agent_access::AgentMode::Dev),
        once: false,
        full: false,
        spaces: Vec::new(),
    })?;
    let two = w.answers(second)[0]
        .as_ref()
        .map_err(|e| e.message.clone())?
        .clone();
    assert_eq!(two["mode"], "act");
    let two_id = two["session"].as_u64().ok_or("no session id")?;
    assert!(two_id > one_id, "a new id for each session");

    // Denied.
    let third = w.pending("agent.requestSession", ask.clone(), Call::script())?;
    w.web_event(WebEvent::AgentSessionDecided {
        reply: third,
        approved: None,
        once: false,
        full: false,
        spaces: Vec::new(),
    })?;
    let err = w.answers(third)[0].clone().expect_err("denied");
    assert_eq!(err.code, ErrorCode::Unavailable);
    assert_eq!(err.message, cmds::AGENT_SESSION_DENIED);

    // Nobody answered within the time: denied; a late approval does nothing.
    let fourth = w.pending("agent.requestSession", ask.clone(), Call::script())?;
    w.web_event(WebEvent::TimerFired { reply: fourth })?;
    let err = w.answers(fourth)[0].clone().expect_err("timed out");
    assert_eq!(err.code, ErrorCode::Unavailable);
    assert_eq!(err.message, cmds::AGENT_SESSION_DENIED);
    w.web_event(WebEvent::AgentSessionDecided {
        reply: fourth,
        approved: Some(emblem_engine::agent_access::AgentMode::Dev),
        once: false,
        full: false,
        spaces: Vec::new(),
    })?;
    assert_eq!(w.answers(fourth).len(), 1);

    // A decision for a reply nobody asked does nothing at all.
    let replies = w.host.replies.len();
    w.web_event(WebEvent::AgentSessionDecided {
        reply: ReplyId(9_999),
        approved: Some(emblem_engine::agent_access::AgentMode::Dev),
        once: false,
        full: false,
        spaces: Vec::new(),
    })?;
    assert_eq!(w.host.replies.len(), replies);

    // Without a peer (a platform that cannot tell) the ask still goes, with `None`.
    let fifth = w.pending(
        "agent.requestSession",
        json!({ "client": "x", "mode": "observe" }),
        Call::script(),
    )?;
    let last = agent_asks(&w).pop().ok_or("no ask")?;
    assert_eq!(last.0, fifth);
    assert_eq!(last.4, None);
    Ok(())
}

/// 3c-ii: **Allow once** is said in the answer (`once: true`), so the app's router can end the
/// session after its first completed call; a session for the whole time says nothing of it.
#[test]
fn allow_once_is_said_in_the_answer() -> Res<()> {
    let mut w = agent_access_on()?;
    let ask = json!({ "client": "claude-code", "mode": "act" });
    let reply = w.pending("agent.requestSession", ask.clone(), Call::script())?;
    w.web_event(WebEvent::AgentSessionDecided {
        reply,
        approved: Some(emblem_engine::agent_access::AgentMode::Act),
        once: true,
        full: false,
        spaces: Vec::new(),
    })?;
    let got = w.answers(reply)[0]
        .as_ref()
        .map_err(|e| e.message.clone())?
        .clone();
    assert_eq!(got["once"], true);
    assert_eq!(got["mode"], "act");
    let reply = w.pending("agent.requestSession", ask, Call::script())?;
    w.web_event(WebEvent::AgentSessionDecided {
        reply,
        approved: Some(emblem_engine::agent_access::AgentMode::Act),
        once: false,
        full: false,
        spaces: Vec::new(),
    })?;
    let got = w.answers(reply)[0]
        .as_ref()
        .map_err(|e| e.message.clone())?
        .clone();
    assert!(got.get("once").is_none(), "{got}");
    Ok(())
}

/// 3c-ii's hand test: in a test world, `approval: true` asks the person through the same path as
/// the real profile (the ask, the 120 s timer, a real session id), and the session it gives is held
/// to its mode. On the real profile `approval` is refused: the person is always asked there.
#[test]
fn approval_in_a_test_world_asks_the_person() -> Res<()> {
    let mut t = World::test_world()?;
    let reply = t.pending(
        "agent.requestSession",
        json!({ "client": "try-agent", "version": "0.1", "mode": "act", "approval": true }),
        Call::script(),
    )?;
    let asks = agent_asks(&t);
    assert_eq!(asks.len(), 1);
    assert_eq!(asks[0].0, reply);
    assert_eq!(asks[0].1, "try-agent");
    assert!(t.web.applied.contains(&Effect::Timer {
        after_ms: cmds::AGENT_SESSION_ASK_MS,
        reply,
    }));
    t.web_event(WebEvent::AgentSessionDecided {
        reply,
        approved: Some(emblem_engine::agent_access::AgentMode::Observe),
        once: false,
        full: false,
        spaces: Vec::new(),
    })?;
    let got = t.answers(reply)[0]
        .as_ref()
        .map_err(|e| e.message.clone())?
        .clone();
    assert_eq!(got["mode"], "observe");
    let session = got["session"].as_u64().ok_or("no session")?;
    assert!(session > 0);
    // The approved session is held to its mode in the test world too.
    let observe = || {
        Call::script_for_agent(emblem_engine::agent_access::AgentGrant::approved(
            session,
            emblem_engine::agent_access::AgentMode::Observe,
        ))
    };
    let err = t
        .exec("tab.new", json!({}), observe())
        .expect_err("observe cannot open a tab");
    assert_eq!(err.code, ErrorCode::Unavailable);
    assert!(t.exec("window.probe", json!({}), observe()).is_ok());
    // Without `approval` the test world is as before.
    assert_eq!(
        t.script(
            "agent.requestSession",
            json!({ "client": "x", "mode": "act", "approval": false }),
        )?,
        json!({ "session": 0, "mode": "test" })
    );

    let mut w = agent_access_on()?;
    let err = w
        .exec(
            "agent.requestSession",
            json!({ "client": "x", "mode": "act", "approval": true }),
            Call::script(),
        )
        .expect_err("refused on the real profile");
    assert_eq!(err.code, ErrorCode::BadParams);
    assert_eq!(err.message, cmds::AGENT_APPROVAL_TEST_ONLY);
    assert!(agent_asks(&w).is_empty());
    Ok(())
}

/// ADR-010 decision 3 ("agent input never reaches Emblem's own UI"), the engine's half: no
/// command approves an agent session. With an ask waiting, every command of the registry is run on
/// every surface (script, script with a dev grant, internal, UI, UI with a gesture), with nothing
/// and with params that look like a decision (`reply`, `approved`, a whole `agentSessionDecided`
/// event for `tab.webEvent`): none of them answers the ask with a session. Only the app's own
/// `Engine::on_web_event(AgentSessionDecided)` does, which only the approval sheet's button
/// handler sends (the app's half of this test is in `apps/emblem`).
#[test]
fn no_command_approves_an_agent_session() -> Res<()> {
    use emblem_engine::agent_access::{AgentGrant, AgentMode};
    let ids: Vec<&'static str> = cmds::all().iter().flatten().map(|s| s.id()).collect();
    assert!(ids.len() > 100, "the whole registry: {}", ids.len());
    for id in ids {
        let mut w = agent_access_on()?;
        let reply = w.pending(
            "agent.requestSession",
            json!({ "client": "claude-code", "mode": "dev" }),
            Call::script(),
        )?;
        let decision = json!({
            "type": "agentSessionDecided",
            "reply": reply.0,
            "approved": "dev",
            "once": false,
        });
        let candidates = [
            json!({}),
            json!({ "reply": reply.0, "approved": "dev", "id": reply.0 }),
            json!({ "event": decision }),
        ];
        for params in candidates {
            let calls = [
                Call::script(),
                Call::script_for_agent(AgentGrant::approved(1, AgentMode::Dev)),
                Call::internal(),
                Call::ui(),
                Call::ui_with_gesture(),
            ];
            for call in calls {
                // Whatever the command does with it (refused, run, pending) is not the point.
                let _ = w
                    .engine
                    .execute(id, params.clone(), call, &mut w.web, &mut w.host);
            }
        }
        let approved = w.answers(reply).into_iter().any(Result::is_ok);
        assert!(!approved, "`{id}` approved an agent session");
    }
    Ok(())
}

/// ADR-010 decision 4, the same rule for the grant prompt (MCP 3d-i): with an origin ask
/// waiting, no command of the registry, on any surface, with params that look like a decision
/// (including a whole `agentOriginDecided` event for `tab.webEvent`), grants the origin. Only the
/// app's own `Engine::on_web_event(AgentOriginDecided)` does, which only the prompt's click sends.
#[test]
fn no_command_grants_an_origin() -> Res<()> {
    use emblem_engine::agent_access::{AgentGrant, AgentMode};
    let ids: Vec<&'static str> = cmds::all().iter().flatten().map(|s| s.id()).collect();
    for id in ids {
        let mut w = origin_world()?;
        let a = w.open(json!({ "url": "https://a.example/" }))?;
        let session = approve(&mut w)?;
        let grant = AgentGrant::approved(session, AgentMode::Dev);
        let reply = w.pending(
            "agent.requestOrigin",
            json!({ "id": a.0, "level": "dev" }),
            Call::script_for_agent(grant),
        )?;
        let decision = json!({ "type": "agentOriginDecided", "reply": reply.0, "allowed": true });
        let candidates = [
            json!({}),
            json!({ "reply": reply.0, "allowed": true, "id": a.0 }),
            json!({ "id": a.0, "level": "dev", "allowed": true }),
            json!({ "id": a.0, "level": "dev" }),
            json!({ "event": decision }),
        ];
        for params in candidates {
            for call in [
                Call::script(),
                Call::script_for_agent(grant),
                Call::internal(),
                Call::ui(),
                Call::ui_with_gesture(),
            ] {
                let _ = w
                    .engine
                    .execute(id, params.clone(), call, &mut w.web, &mut w.host);
            }
        }
        let granted = w.answers(reply).into_iter().any(Result::is_ok);
        assert!(!granted, "`{id}` granted an origin");
        let a_origin = origin_of("https://a.example/")?;
        let held = w.engine.agent_origins_of(session).is_some_and(|o| {
            o.allows(
                AgentMode::Dev,
                &a_origin,
                emblem_engine::agent_access::OriginLevel::Act,
            )
        });
        assert!(!held, "`{id}` left a grant behind");
    }
    Ok(())
}

// ---- origin grants (ADR-010 decision 4, MCP Phase 3d-i) -----------------------------------------

/// The real profile with Agent access on, and a web engine that can act in a page.
fn origin_world() -> Res<World> {
    let mut w = agent_access_on()?;
    w.web = FakeWeb::with_caps(agent_caps());
    Ok(w)
}

/// A test world with a web engine that can act in a page.
fn origin_test_world() -> Res<World> {
    let mut w = World::test_world()?;
    w.web = FakeWeb::with_caps(agent_caps());
    Ok(w)
}

fn agent_caps() -> emblem_engine::Capabilities {
    emblem_engine::Capabilities {
        engine: emblem_engine::EngineKind::Fake,
        isolated_world: true,
        agent_snapshot: true,
        agent_frames: true,
        agent_js_input: true,
        agent_trusted_input: true,
        ..Default::default()
    }
}

fn origin_of(s: &str) -> Res<emblem_primitives::WebOrigin> {
    url(s)?
        .web_origin()
        .ok_or_else(|| format!("{s} has no origin").into())
}

fn session(id: u64, mode: emblem_engine::agent_access::AgentMode) -> Call {
    Call::script_for_agent(emblem_engine::agent_access::AgentGrant::approved(id, mode))
}

/// A session the person approves through the sheet (`agent.requestSession`, then the app's
/// `AgentSessionDecided`; `approval: true` in a test world), in `mode`, with the person's spaces
/// `spaces` turned on besides the Agent Space (MCP 3d-ii). The answer.
fn approve_with(
    w: &mut World,
    mode: emblem_engine::agent_access::AgentMode,
    spaces: &[SpaceId],
) -> Res<Value> {
    let test_world = w.state().world_is_test;
    let reply = w.pending(
        "agent.requestSession",
        json!({ "client": "claude-code", "mode": mode, "approval": test_world }),
        Call::script(),
    )?;
    w.web_event(WebEvent::AgentSessionDecided {
        reply,
        approved: Some(mode),
        once: false,
        full: false,
        spaces: spaces.to_vec(),
    })?;
    let answer = (**w.answers(reply).first().ok_or("no answer")?).clone()?;
    Ok(answer)
}

/// `approve_with` in dev mode with the home space (Personal) in the session's scope, where the
/// tests of 3c and 3d-i open their tabs: the session's id.
fn approve(w: &mut World) -> Res<u64> {
    let answer = approve_with(
        w,
        emblem_engine::agent_access::AgentMode::Dev,
        &[SpaceId::FIRST],
    )?;
    Ok(answer["session"].as_u64().ok_or("no session")?)
}

/// `agent.act` on tab `tab` (a click on `e1`) for `call`: `Ok` when it went through to the page
/// (it waits for the page's answer), else why not.
fn act(w: &mut World, tab: TabId, call: Call) -> Result<ReplyId, EngineError> {
    w.pending(
        "agent.act",
        json!({ "id": tab.0, "ref_id": "e1", "action": "click" }),
        call,
    )
}

/// `agent.consoleMessages` on tab `tab` for `call`.
fn console(w: &mut World, tab: TabId, call: Call) -> Result<Value, EngineError> {
    w.exec("agent.consoleMessages", json!({ "id": tab.0 }), call)
}

/// The `AskAgentOrigin` effects the app got, as `(reply, session, tab, origin, level, title)`.
fn origin_asks(
    w: &World,
) -> Vec<(
    ReplyId,
    u64,
    TabId,
    String,
    emblem_engine::agent_access::OriginLevel,
    String,
)> {
    w.web
        .applied
        .iter()
        .filter_map(|e| match e {
            Effect::AskAgentOrigin {
                reply,
                session,
                tab,
                origin,
                level,
                title,
            } => Some((
                *reply,
                *session,
                *tab,
                origin.to_string(),
                *level,
                title.clone(),
            )),
            _ => None,
        })
        .collect()
}

/// `agent.requestOrigin {id, level}` for `call`, answered by the person with `allowed`: the
/// answer.
fn ask_origin(
    w: &mut World,
    tab: TabId,
    level: &str,
    call: Call,
    allowed: bool,
) -> Result<Value, EngineError> {
    let reply = w.pending(
        "agent.requestOrigin",
        json!({ "id": tab.0, "level": level }),
        call,
    )?;
    w.web_event(WebEvent::AgentOriginDecided { reply, allowed })?;
    match w.answers(reply).as_slice() {
        [one] => (*one).clone(),
        more => Err(EngineError::new(
            ErrorCode::Internal,
            format!("{} answers", more.len()),
        )),
    }
}

/// The heart of 3d-i on the real profile: `agent.act` is refused on an origin the person has not
/// granted, with a sentence naming the origin and the command to call; `agent.requestOrigin` asks
/// the person (the effect, the tab's title, a 120 s timer); allowed, the act goes through, and a
/// second ask is answered at once. The grant covers that origin only: not another host, nor the
/// same host on another port or scheme. Navigating needs no grant, and what was read is recorded.
#[test]
fn acting_on_a_page_needs_its_origin_granted() -> Res<()> {
    use emblem_engine::agent_access::{AgentMode, OriginLevel};
    let mut w = origin_world()?;
    let a = w.open(json!({ "url": "https://a.example/inbox" }))?;
    let b = w.open(json!({ "url": "https://b.example/" }))?;
    let a_http = w.open(json!({ "url": "http://a.example/" }))?;
    let a_port = w.open(json!({ "url": "https://a.example:8443/" }))?;
    let s3 = approve(&mut w)?;
    let s = || session(s3, AgentMode::Act);

    let err = act(&mut w, a, s()).expect_err("no grant yet");
    assert_eq!(err.code, ErrorCode::Unavailable);
    assert_eq!(
        err.message,
        "`agent.act` on https://a.example needs an act grant: call agent.requestOrigin"
    );
    // The other page-changing commands are held the same way; navigating is not.
    for (cmd, params) in [
        (
            "agent.fillForm",
            json!({ "id": a.0, "fields": [{ "ref_id": "e1", "value": "x" }] }),
        ),
        ("agent.handleDialog", json!({ "id": a.0, "accept": true })),
    ] {
        let err = w.exec(cmd, params, s()).expect_err(cmd);
        assert!(
            err.message.contains("needs an act grant"),
            "{cmd}: {}",
            err.message
        );
    }
    w.exec(
        "tab.navigate",
        json!({ "id": b.0, "url": "https://c.example/" }),
        s(),
    )?;
    w.exec(
        "tab.navigate",
        json!({ "id": b.0, "url": "https://b.example/" }),
        s(),
    )?;

    // The ask: the app is asked, with the origin, the level and the tab's title, and a timer.
    let reply = w.pending(
        "agent.requestOrigin",
        json!({ "id": a.0, "level": "act" }),
        s(),
    )?;
    let asks = origin_asks(&w);
    assert_eq!(asks.len(), 1);
    assert_eq!(asks[0].0, reply);
    assert_eq!(asks[0].1, s3);
    assert_eq!(asks[0].2, a);
    assert_eq!(asks[0].3, "https://a.example");
    assert_eq!(asks[0].4, OriginLevel::Act);
    assert_eq!(asks[0].5, w.tab(a)?.label());
    assert!(w.web.applied.contains(&Effect::Timer {
        after_ms: cmds::AGENT_ORIGIN_ASK_MS,
        reply,
    }));
    assert_eq!(cmds::AGENT_ORIGIN_ASK_MS, 120_000);
    assert!(
        w.answers(reply).is_empty(),
        "nothing until the person answers"
    );
    // The call was not held: the act is still refused while the ask waits.
    assert!(act(&mut w, a, s()).is_err());
    w.web_event(WebEvent::AgentOriginDecided {
        reply,
        allowed: true,
    })?;
    let got = w.answers(reply)[0].clone()?;
    assert_eq!(
        got,
        json!({ "origin": "https://a.example", "level": "act", "granted": true })
    );
    act(&mut w, a, s())?;
    // A second ask is answered at once, without the person.
    let again = w.exec(
        "agent.requestOrigin",
        json!({ "id": a.0, "level": "act" }),
        s(),
    )?;
    assert_eq!(again["granted"], true);
    assert_eq!(origin_asks(&w).len(), 1);

    // Origin A does not cover B, nor A over http, nor A on another port.
    for other in [b, a_http, a_port] {
        let err = act(&mut w, other, s()).expect_err("another origin");
        assert!(
            err.message.contains("needs an act grant"),
            "{}",
            err.message
        );
    }
    // Nor another session.
    let s4 = approve(&mut w)?;
    assert!(act(&mut w, a, session(s4, AgentMode::Act)).is_err());

    // What the session read or navigated is in its `read` set; it gates nothing.
    w.pending("agent.snapshot", json!({ "id": a.0 }), s())?;
    let read = w
        .engine
        .agent_origins_of(s3)
        .ok_or("no origins")?
        .read()
        .clone();
    assert!(read.contains(&origin_of("https://a.example/")?));
    assert!(read.contains(&origin_of("https://b.example/")?), "{read:?}");
    Ok(())
}

/// Observe can't act, even on an origin its session holds; it can't be granted act either. Dev
/// commands need a dev session and a dev grant; a dev grant covers act. A dev session holds
/// localhost, 127.0.0.1, [::1] and `*.test` from the start; an act session does not.
#[test]
fn modes_and_levels_hold_with_grants() -> Res<()> {
    use emblem_engine::agent_access::AgentMode;
    let mut w = origin_world()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let local = w.open(json!({ "url": "http://localhost:3000/" }))?;
    let dot_test = w.open(json!({ "url": "https://app.test/" }))?;
    let look_alike = w.open(json!({ "url": "http://localhost.evil.com/" }))?;

    // Session 7 holds act on A, then is used in observe mode: still no act.
    let [s7, s8, s9, s10, s11] = [(); 5].map(|()| approve(&mut w).unwrap_or(0));
    ask_origin(&mut w, a, "act", session(s7, AgentMode::Act), true)?;
    let err = act(&mut w, a, session(s7, AgentMode::Observe)).expect_err("observe");
    assert!(
        err.message.contains("needs an agent session in act mode"),
        "{}",
        err.message
    );
    let err = w
        .exec(
            "agent.requestOrigin",
            json!({ "id": a.0, "level": "act" }),
            session(s8, AgentMode::Observe),
        )
        .expect_err("observe can't be granted act");
    assert_eq!(err.code, ErrorCode::Unavailable);
    assert!(err.message.contains("act mode"), "{}", err.message);

    // Dev commands: an act session can't, whatever it holds; dev on an act session is refused.
    let err = console(&mut w, a, session(s7, AgentMode::Act)).expect_err("act can't debug");
    assert!(err.message.contains("dev mode"), "{}", err.message);
    let err = w
        .exec(
            "agent.requestOrigin",
            json!({ "id": a.0, "level": "dev" }),
            session(s7, AgentMode::Act),
        )
        .expect_err("dev needs a dev session");
    assert!(err.message.contains("dev mode"), "{}", err.message);

    // A dev session: dev tools need a dev grant on A; with it, act works too.
    let d = || session(s9, AgentMode::Dev);
    let err = console(&mut w, a, d()).expect_err("no dev grant");
    assert_eq!(
        err.message,
        "`agent.consoleMessages` on https://a.example needs a dev grant: call agent.requestOrigin"
    );
    assert!(act(&mut w, a, d()).is_err(), "nothing held yet");
    // An act grant does not open dev tools.
    ask_origin(&mut w, a, "act", d(), true)?;
    act(&mut w, a, d())?;
    assert!(console(&mut w, a, d()).is_err(), "act does not cover dev");
    ask_origin(&mut w, a, "dev", d(), true)?;
    console(&mut w, a, d())?;
    let e = || session(s10, AgentMode::Dev);
    ask_origin(&mut w, a, "dev", e(), true)?;
    act(&mut w, a, e())?;

    // The dev defaults: a dev session needs no ask for localhost or *.test, an act session does,
    // and a look-alike host is not one.
    console(&mut w, local, d())?;
    console(&mut w, dot_test, d())?;
    act(&mut w, local, d())?;
    let granted = w.exec(
        "agent.requestOrigin",
        json!({ "id": local.0, "level": "dev" }),
        d(),
    )?;
    assert_eq!(granted["origin"], "http://localhost:3000");
    assert!(act(&mut w, local, session(s11, AgentMode::Act)).is_err());
    assert!(console(&mut w, look_alike, d()).is_err());
    Ok(())
}

/// The person says no, or nothing for 120 s: the ask is answered "the person denied …", no grant
/// is made, and a late answer changes nothing.
#[test]
fn a_denied_or_unanswered_origin_ask_grants_nothing() -> Res<()> {
    use emblem_engine::agent_access::AgentMode;
    let mut w = origin_world()?;
    let b = w.open(json!({ "url": "https://b.example/" }))?;
    let s12 = approve(&mut w)?;
    let s = || session(s12, AgentMode::Act);
    let err = ask_origin(&mut w, b, "act", s(), false).expect_err("denied");
    assert_eq!(err.code, ErrorCode::Unavailable);
    assert_eq!(err.message, "the person denied act on https://b.example");
    assert!(act(&mut w, b, s()).is_err());

    let reply = w.pending(
        "agent.requestOrigin",
        json!({ "id": b.0, "level": "act" }),
        s(),
    )?;
    w.web_event(WebEvent::TimerFired { reply })?;
    let err = w.answers(reply)[0].clone().expect_err("timed out");
    assert_eq!(err.message, "the person denied act on https://b.example");
    w.web_event(WebEvent::AgentOriginDecided {
        reply,
        allowed: true,
    })?;
    assert_eq!(w.answers(reply).len(), 1);
    assert!(act(&mut w, b, s()).is_err(), "a late yes grants nothing");
    // A decision for a reply nobody asked does nothing.
    let replies = w.host.replies.len();
    w.web_event(WebEvent::AgentOriginDecided {
        reply: ReplyId(9_999),
        allowed: true,
    })?;
    assert_eq!(w.host.replies.len(), replies);
    Ok(())
}

/// A session's grants die with it (the app tells the engine: Stop, idle, Allow once, sleep, its
/// connection closed), and an ask of it still waiting is answered at once. Agent access turned off
/// and a profile switch drop every session's grants.
#[test]
fn grants_end_with_their_session() -> Res<()> {
    use emblem_engine::agent_access::AgentMode;
    let mut w = origin_world()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let b = w.open(json!({ "url": "https://b.example/" }))?;
    let [s20, s21, s22] = [(); 3].map(|()| approve(&mut w).unwrap_or(0));
    let s = || session(s20, AgentMode::Act);
    ask_origin(&mut w, a, "act", s(), true)?;
    act(&mut w, a, s())?;
    let waiting = w.pending(
        "agent.requestOrigin",
        json!({ "id": b.0, "level": "act" }),
        s(),
    )?;
    // Another session's ask is left alone.
    let other = w.pending(
        "agent.requestOrigin",
        json!({ "id": b.0, "level": "act" }),
        session(s21, AgentMode::Act),
    )?;
    w.engine.end_agent_session(
        s20,
        emblem_domain::agent_activity::SessionEnd::Stop,
        &mut w.web,
        &mut w.host,
    );
    assert!(w.engine.agent_origins_of(s20).is_none());
    assert!(w.engine.agent_scope_of(s20).is_none(), "its scope goes too");
    assert!(act(&mut w, a, s()).is_err(), "the grant is gone");
    let err = w.answers(waiting)[0].clone().expect_err("ended");
    assert_eq!(err.message, cmds::AGENT_ORIGIN_SESSION_ENDED);
    assert!(w.answers(other).is_empty());
    // The person's late yes for the ended session's ask grants nothing.
    w.web_event(WebEvent::AgentOriginDecided {
        reply: waiting,
        allowed: true,
    })?;
    assert!(act(&mut w, b, s()).is_err());

    // Agent access off: every session's grants go, and waiting asks are answered.
    ask_origin(&mut w, a, "act", session(s22, AgentMode::Act), true)?;
    w.ui(
        "settings.set",
        json!({ "key": "agent_access", "value": false }),
    )?;
    assert!(w.engine.agent_origins_of(s22).is_none());
    assert!(w.engine.agent_scope_of(s22).is_none());
    assert_eq!(
        w.answers(other)[0].clone().expect_err("ended").message,
        cmds::AGENT_ORIGIN_SESSION_ENDED
    );
    w.ui(
        "settings.set",
        json!({ "key": "agent_access", "value": true }),
    )?;
    assert!(act(&mut w, a, session(s22, AgentMode::Act)).is_err());

    // A profile switch: gone too.
    let s23 = approve(&mut w)?;
    ask_origin(&mut w, a, "act", session(s23, AgentMode::Act), true)?;
    w.engine
        .install_state(|state| state, &mut w.web, &mut w.host);
    assert!(w.engine.agent_origins_of(s23).is_none());
    assert!(w.engine.agent_scope_of(s23).is_none());
    Ok(())
}

/// R4 and internal pages, through `execute` with a grant: a session can't see a private tab in
/// the probe, can't target it with a read, an act or an ask (each answers as for a tab that does
/// not exist), and can't read, act on or get a grant for `emblem://`. A tab with no http(s) page
/// has no origin to grant.
#[test]
fn a_session_never_reaches_a_private_tab_or_an_internal_page() -> Res<()> {
    use emblem_engine::agent_access::AgentMode;
    for test_world in [false, true] {
        let mut w = if test_world {
            origin_test_world()?
        } else {
            origin_world()?
        };
        let s30 = approve(&mut w)?;
        let d = || session(s30, AgentMode::Dev);
        let private = w.open(json!({ "url": "https://p.example/", "private": true }))?;
        assert!(w.tab(private)?.private);
        let probe = w.exec("window.probe", json!({}), d())?;
        let listed: Vec<u64> = probe["tabs"]
            .as_array()
            .ok_or("no tabs")?
            .iter()
            .filter_map(|t| t["id"].as_u64())
            .collect();
        assert!(!listed.contains(&private.0), "{test_world}: {listed:?}");
        assert_eq!(
            probe["selected"],
            Value::Null,
            "the private tab is selected"
        );
        let nothing = format!("no tab {}", private.0);
        for (cmd, params) in [
            (
                "agent.requestOrigin",
                json!({ "id": private.0, "level": "act" }),
            ),
            (
                "agent.act",
                json!({ "id": private.0, "ref_id": "e1", "action": "click" }),
            ),
            ("agent.consoleMessages", json!({ "id": private.0 })),
            ("agent.snapshot", json!({ "id": private.0 })),
            ("page.text", json!({ "id": private.0 })),
        ] {
            let err = w.exec(cmd, params, d()).expect_err(cmd);
            assert_eq!(err.code, ErrorCode::NotFound, "{test_world} {cmd}");
            assert_eq!(err.message, nothing, "{test_world} {cmd}");
        }
        assert!(origin_asks(&w).is_empty());

        let settings = open_page(&mut w, "settings")?;
        for (cmd, params) in [
            (
                "agent.requestOrigin",
                json!({ "id": settings.0, "level": "act" }),
            ),
            (
                "agent.act",
                json!({ "id": settings.0, "ref_id": "e1", "action": "click" }),
            ),
            (
                "agent.enableShim",
                json!({ "id": settings.0, "enabled": true }),
            ),
        ] {
            let err = w.exec(cmd, params, d()).expect_err(cmd);
            assert_eq!(err.code, ErrorCode::Unavailable, "{test_world} {cmd}");
            assert_eq!(err.message, cmds::AGENT_INTERNAL_PAGE, "{test_world} {cmd}");
        }
        for (cmd, params) in [
            ("agent.snapshot", json!({ "id": settings.0 })),
            ("page.text", json!({ "id": settings.0 })),
        ] {
            let err = w.exec(cmd, params, d()).expect_err(cmd);
            assert_eq!(err.code, ErrorCode::Unavailable, "{test_world} {cmd}");
        }
        let blank = w.open(json!({}))?;
        let err = w
            .exec(
                "agent.requestOrigin",
                json!({ "id": blank.0, "level": "act" }),
                d(),
            )
            .expect_err("blank");
        assert_eq!(err.message, cmds::AGENT_NO_WEB_ORIGIN);
        assert!(origin_asks(&w).is_empty());
    }
    Ok(())
}

/// In a test world: a session the person approved (`approval: true`) is held to the same origin
/// rules; a plain script call is exactly as ADR-009 has it (acts with no grant, sees private
/// tabs), and can't ask for an origin (it has no session).
#[test]
fn a_test_world_holds_approved_sessions_to_origins_and_leaves_plain_calls_alone() -> Res<()> {
    use emblem_engine::agent_access::AgentMode;
    let mut t = origin_test_world()?;
    let a = t.open(json!({ "url": "https://a.example/" }))?;
    let private = t.open(json!({ "url": "https://p.example/", "private": true }))?;
    // Plain calls: as before.
    act(&mut t, a, Call::script())?;
    console(&mut t, a, Call::script())?;
    let probe = t.script("window.probe", json!({}))?;
    assert!(probe.to_string().contains(&format!("\"id\":{}", private.0)));
    let err = t
        .exec(
            "agent.requestOrigin",
            json!({ "id": a.0, "level": "act" }),
            Call::script(),
        )
        .expect_err("no session");
    assert_eq!(err.message, cmds::AGENT_NEEDS_SESSION);

    // A session approved through the sheet.
    let reply = t.pending(
        "agent.requestSession",
        json!({ "client": "try-agent", "mode": "act", "approval": true }),
        Call::script(),
    )?;
    t.web_event(WebEvent::AgentSessionDecided {
        reply,
        approved: Some(AgentMode::Act),
        once: false,
        full: false,
        spaces: vec![SpaceId::FIRST],
    })?;
    let id = t.answers(reply)[0].clone()?["session"]
        .as_u64()
        .ok_or("no session")?;
    let s = || session(id, AgentMode::Act);
    let err = act(&mut t, a, s()).expect_err("needs a grant");
    assert!(
        err.message.contains("needs an act grant"),
        "{}",
        err.message
    );
    ask_origin(&mut t, a, "act", s(), true)?;
    act(&mut t, a, s())?;
    Ok(())
}

/// With Agent access on, the real profile still needs a session to ask for an origin.
#[test]
fn an_origin_ask_needs_a_session_on_the_real_profile() -> Res<()> {
    let mut w = origin_world()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let err = w
        .exec(
            "agent.requestOrigin",
            json!({ "id": a.0, "level": "act" }),
            Call::script(),
        )
        .expect_err("no session");
    assert_eq!(err.message, cmds::AGENT_NEEDS_SESSION);
    Ok(())
}

// ---- the Agent Space and each session's space scope (ADR-010 decision 4, MCP 3d-ii) -------------

/// The profile's Agent Space, if it has one.
fn agent_space_of(w: &World) -> Option<emblem_domain::Space> {
    w.state().spaces.agent_space().cloned()
}

/// The ids of the tabs `window.probe` lists for `call`.
fn probe_ids(w: &mut World, call: Call) -> Res<Vec<u64>> {
    let probe = w.exec("window.probe", json!({}), call)?;
    Ok(probe["tabs"]
        .as_array()
        .ok_or("no tabs")?
        .iter()
        .filter_map(|t| t["id"].as_u64())
        .collect())
}

/// The session id of an approval's answer.
fn session_of(answer: &Value) -> Res<u64> {
    Ok(answer["session"].as_u64().ok_or("no session")?)
}

/// MCP 3d-ii, on the real profile and on a test world's approved session: nothing makes the Agent
/// Space before the person approves a session (not the start, not plain calls, not a denial, not
/// a timeout). The first approval makes it ("Agent", 🤖, signed out, a store of its own), writes it
/// like any space, and leaves the person where they are; a second approval makes no other. Deleted
/// by the person, the next approval makes a new one with a new id (so a new, empty store).
#[test]
fn the_agent_space_is_made_at_the_first_approval_only() -> Res<()> {
    use emblem_engine::agent_access::AgentMode;
    for test_world in [false, true] {
        let mut w = if test_world {
            origin_test_world()?
        } else {
            origin_world()?
        };
        w.open(json!({ "url": "https://a.example/" }))?;
        if test_world {
            w.script("window.probe", json!({}))?;
            w.script(
                "agent.requestSession",
                json!({ "client": "x", "mode": "act" }),
            )?;
            w.script("tab.new", json!({ "url": "https://b.example/" }))?;
        }
        let ask = json!({ "client": "x", "mode": "act", "approval": test_world });
        let denied = w.pending("agent.requestSession", ask.clone(), Call::script())?;
        w.web_event(WebEvent::AgentSessionDecided {
            reply: denied,
            approved: None,
            once: false,
            full: false,
            spaces: vec![SpaceId::FIRST],
        })?;
        let timed_out = w.pending("agent.requestSession", ask.clone(), Call::script())?;
        w.web_event(WebEvent::TimerFired { reply: timed_out })?;
        assert!(agent_space_of(&w).is_none(), "{test_world}");
        assert_eq!(w.state().spaces.list().len(), 1, "{test_world}");

        let written = w.host.persisted.len();
        let answer = approve_with(&mut w, AgentMode::Act, &[])?;
        let made = agent_space_of(&w).ok_or("no Agent Space")?;
        assert_eq!(
            (made.name.as_str(), made.icon.as_str()),
            ("Agent", "\u{1F916}")
        );
        assert!(made.agent && !made.shares_sign_ins);
        assert_ne!(made.id, SpaceId::FIRST);
        assert_eq!(
            answer["spaces"],
            json!([{ "id": made.id.get(), "name": "Agent", "agent": true }]),
            "{test_world}"
        );
        assert_eq!(w.state().spaces.current(), SpaceId::FIRST, "not entered");
        assert!(
            w.host.persisted[written..].iter().any(|r| matches!(
                r,
                Record::Spaces(doc) if doc.list.iter().any(|s| s.agent && s.id == made.id)
            )),
            "{test_world}: written to this world's own profile store"
        );

        let second = approve_with(&mut w, AgentMode::Observe, &[SpaceId::FIRST])?;
        assert_eq!(
            w.state().spaces.list().iter().filter(|s| s.agent).count(),
            1
        );
        assert_eq!(
            second["spaces"],
            json!([
                { "id": 1, "name": "Personal", "agent": false },
                { "id": made.id.get(), "name": "Agent", "agent": true },
            ])
        );

        w.ui(
            "settings.set",
            json!({ "key": "flags.spaces", "value": true }),
        )?;
        let deleted = w.ui("space.delete", json!({ "space": made.id }))?;
        assert_eq!(deleted["erased"], true, "its own store is erased");
        assert!(agent_space_of(&w).is_none());
        approve_with(&mut w, AgentMode::Act, &[])?;
        let again = agent_space_of(&w).ok_or("not made again")?;
        assert!(again.id.get() > made.id.get(), "a new id, a new store");
    }
    // A profile with no room for another space: the approval fails and says why.
    let mut w = origin_world()?;
    w.ui(
        "settings.set",
        json!({ "key": "flags.spaces", "value": true }),
    )?;
    while w.state().spaces.list().len() < 32 {
        w.ui("space.new", json!({}))?;
    }
    let reply = w.pending(
        "agent.requestSession",
        json!({ "client": "x", "mode": "act" }),
        Call::script(),
    )?;
    w.web_event(WebEvent::AgentSessionDecided {
        reply,
        approved: Some(AgentMode::Act),
        once: false,
        full: false,
        spaces: Vec::new(),
    })?;
    let err = w.answers(reply)[0].clone().expect_err("no room");
    assert_eq!(err.message, cmds::AGENT_SPACE_NO_ROOM);
    assert!(agent_space_of(&w).is_none());
    Ok(())
}

/// MCP 3d-ii: by default a session's scope is the Agent Space alone. A tab of Personal is not in
/// its probe, can't be read, acted on, navigated, closed or selected, and its origin can't be asked
/// for: each answers as for a tab that does not exist. `tab.new` opens in the Agent Space, in the
/// background, on that space's own store; the person's space and selected tab do not change. The
/// session sees, reads, is granted, acts on and selects that tab where it is.
#[test]
fn a_default_scope_session_sees_and_opens_only_in_the_agent_space() -> Res<()> {
    use emblem_engine::agent_access::AgentMode;
    for test_world in [false, true] {
        let mut w = if test_world {
            origin_test_world()?
        } else {
            origin_world()?
        };
        let p = w.open(json!({ "url": "https://p.example/" }))?;
        let id = session_of(&approve_with(&mut w, AgentMode::Dev, &[])?)?;
        let s = || session(id, AgentMode::Dev);
        let agent = agent_space_of(&w).ok_or("no Agent Space")?.id;
        assert_eq!(
            w.engine.agent_scope_of(id),
            Some(&BTreeSet::from([agent])),
            "{test_world}"
        );

        let probe = w.exec("window.probe", json!({}), s())?;
        assert_eq!(probe["tabs"], json!([]), "{test_world}");
        assert_eq!(probe["selected"], Value::Null);
        assert_eq!(probe["downloads"], json!([]));
        let nothing = format!("no tab {}", p.0);
        for (cmd, params) in [
            ("agent.snapshot", json!({ "id": p.0 })),
            ("page.text", json!({ "id": p.0 })),
            ("agent.requestOrigin", json!({ "id": p.0, "level": "act" })),
            (
                "agent.act",
                json!({ "id": p.0, "ref_id": "e1", "action": "click" }),
            ),
            ("agent.consoleMessages", json!({ "id": p.0 })),
            (
                "tab.navigate",
                json!({ "id": p.0, "url": "https://x.example/" }),
            ),
            ("tab.close", json!({ "id": p.0 })),
            ("tab.select", json!({ "id": p.0 })),
            ("tab.reload", json!({ "id": p.0 })),
        ] {
            let err = w.exec(cmd, params, s()).expect_err(cmd);
            assert_eq!(err.code, ErrorCode::NotFound, "{test_world} {cmd}");
            assert_eq!(err.message, nothing, "{test_world} {cmd}");
        }
        let err = w
            .exec("tab.close", json!({}), s())
            .expect_err("the selected tab is Personal's");
        assert_eq!(err.code, ErrorCode::NotFound);
        assert!(origin_asks(&w).is_empty());
        assert!(w.tab(p).is_ok(), "nothing happened to it");
        // A second later: a session makes at most 20 calls a second (ADR-011).
        w.clock.advance(1_000);

        let before = w.web.applied.len();
        let opened = w.exec("tab.new", json!({ "url": "https://q.example/" }), s())?;
        let q: TabId = serde_json::from_value(opened["id"].clone())?;
        assert_eq!(w.state().space_holding(q), Some(agent), "{test_world}");
        assert_eq!(w.state().spaces.current(), SpaceId::FIRST);
        assert_eq!(w.state().strip.selected, Some(p), "the person's tab stays");
        let store = StoreKey::Space(w.state().profiles.current().clone(), agent);
        assert!(w.web.applied[before..].iter().any(|e| matches!(
            e,
            Effect::CreateView { tab, store: on, private: false, .. } if *tab == q && *on == store
        )));
        let made = w.state().find_tab(q).ok_or("no tab")?;
        assert_eq!(made.life, Life::Background);
        assert_eq!(
            made.origin,
            TabOrigin::Bench,
            "a script's tab: never written"
        );

        let probe = w.exec("window.probe", json!({}), s())?;
        assert_eq!(probe["tabs"].as_array().map(Vec::len), Some(1));
        assert_eq!(probe["tabs"][0]["id"], q.0);
        assert_eq!(probe["tabs"][0]["space"], agent.get());
        assert_eq!(probe["selected"], Value::Null, "Personal is on screen");
        w.pending("agent.snapshot", json!({ "id": q.0 }), s())?;
        w.pending("page.text", json!({ "id": q.0 }), s())?;
        assert!(act(&mut w, q, s()).is_err(), "no grant yet");
        ask_origin(&mut w, q, "act", s(), true)?;
        act(&mut w, q, s())?;
        w.exec(
            "tab.navigate",
            json!({ "id": q.0, "url": "https://q.example/next" }),
            s(),
        )?;
        w.exec("tab.select", json!({ "id": q.0 }), s())?;
        assert_eq!(
            w.state()
                .parked
                .get(&agent)
                .and_then(|strip| strip.selected),
            Some(q),
            "selected in its own space"
        );
        assert_eq!(w.state().spaces.current(), SpaceId::FIRST, "not entered");
        assert_eq!(w.state().strip.selected, Some(p));
        assert_eq!(w.tab(p)?.life, Life::Active);

        if test_world {
            // A plain call sees the strip on screen as before, and no `space`.
            let probe = w.script("window.probe", json!({}))?;
            assert_eq!(probe["tabs"].as_array().map(Vec::len), Some(1));
            assert_eq!(probe["tabs"][0]["id"], p.0);
            assert!(probe["tabs"][0].get("space").is_none());
        }
        w.exec("tab.close", json!({ "id": q.0 }), s())?;
        assert_eq!(w.state().space_holding(q), None, "closed where it was");
    }
    Ok(())
}

/// MCP 3d-ii: a space the person turned on in the sheet is in the session's scope: its tabs are
/// listed and readable. Private tabs stay invisible even there (R4), `tab.new` still opens in the
/// Agent Space, and an id that is no space adds nothing.
#[test]
fn turning_a_space_on_shows_its_tabs_and_private_tabs_stay_hidden() -> Res<()> {
    use emblem_engine::agent_access::AgentMode;
    for test_world in [false, true] {
        let mut w = if test_world {
            origin_test_world()?
        } else {
            origin_world()?
        };
        let p = w.open(json!({ "url": "https://p.example/" }))?;
        let private = w.open(json!({ "url": "https://secret.example/", "private": true }))?;
        let answer = approve_with(&mut w, AgentMode::Dev, &[SpaceId::FIRST])?;
        let id = session_of(&answer)?;
        let s = || session(id, AgentMode::Dev);
        let agent = agent_space_of(&w).ok_or("no Agent Space")?.id;
        assert_eq!(
            answer["spaces"],
            json!([
                { "id": 1, "name": "Personal", "agent": false },
                { "id": agent.get(), "name": "Agent", "agent": true },
            ])
        );
        assert_eq!(probe_ids(&mut w, s())?, [p.0], "{test_world}");
        let probe = w.exec("window.probe", json!({}), s())?;
        assert_eq!(
            probe["selected"],
            Value::Null,
            "the private tab is selected"
        );
        assert_eq!(probe["tabs"][0]["space"], 1);
        w.ui("tab.select", json!({ "id": p.0 }))?;
        let probe = w.exec("window.probe", json!({}), s())?;
        assert_eq!(probe["selected"], p.0);
        w.pending("agent.snapshot", json!({ "id": p.0 }), s())?;
        let err = w
            .exec(
                "agent.requestOrigin",
                json!({ "id": private.0, "level": "act" }),
                s(),
            )
            .expect_err("private");
        assert_eq!(err.code, ErrorCode::NotFound);

        let opened = w.exec("tab.new", json!({ "url": "https://q.example/" }), s())?;
        let q: TabId = serde_json::from_value(opened["id"].clone())?;
        assert_eq!(w.state().space_holding(q), Some(agent), "{test_world}");
        assert_eq!(w.state().strip.selected, Some(p));
        assert_eq!(probe_ids(&mut w, s())?, [p.0, q.0], "on screen first");

        let narrow = approve_with(&mut w, AgentMode::Dev, &[SpaceId::from_raw(999), agent])?;
        let narrow = session_of(&narrow)?;
        assert_eq!(
            w.engine.agent_scope_of(narrow),
            Some(&BTreeSet::from([agent]))
        );
        assert_eq!(probe_ids(&mut w, session(narrow, AgentMode::Dev))?, [q.0]);
    }
    Ok(())
}

/// MCP 3d-ii: a session's scope dies with it (and a session the engine holds no scope for sees no
/// space at all); the Agent Space stays, as any space does. When the person deletes the Agent
/// Space during a session, `tab.new` opens in the first space of its scope that is left (in the
/// background), or is refused when none is.
#[test]
fn a_sessions_scope_ends_with_it_and_survives_no_deleted_space() -> Res<()> {
    let mut w = origin_world()?;
    let p = w.open(json!({ "url": "https://p.example/" }))?;
    let id = approve(&mut w)?;
    let s = || session(id, emblem_engine::agent_access::AgentMode::Dev);
    w.exec("tab.new", json!({ "url": "https://q.example/" }), s())?;
    assert_eq!(probe_ids(&mut w, s())?.len(), 2);
    w.engine.end_agent_session(
        id,
        emblem_domain::agent_activity::SessionEnd::Stop,
        &mut w.web,
        &mut w.host,
    );
    assert!(w.engine.agent_scope_of(id).is_none());
    assert_eq!(probe_ids(&mut w, s())?, Vec::<u64>::new());
    let err = w.exec("tab.new", json!({}), s()).expect_err("no scope");
    assert_eq!(err.message, cmds::AGENT_NO_SPACE);
    let err = w
        .exec("page.text", json!({ "id": p.0 }), s())
        .expect_err("no scope");
    assert_eq!(err.code, ErrorCode::NotFound);
    assert!(agent_space_of(&w).is_some(), "the space stays");
    assert_eq!(
        probe_ids(
            &mut w,
            session(999, emblem_engine::agent_access::AgentMode::Dev)
        )?,
        Vec::<u64>::new(),
        "never approved: no space"
    );

    let wide = approve(&mut w)?;
    let only_agent = session_of(&approve_with(
        &mut w,
        emblem_engine::agent_access::AgentMode::Dev,
        &[],
    )?)?;
    let agent = agent_space_of(&w).ok_or("no Agent Space")?.id;
    w.ui(
        "settings.set",
        json!({ "key": "flags.spaces", "value": true }),
    )?;
    w.ui("space.delete", json!({ "space": agent }))?;
    let opened = w.exec(
        "tab.new",
        json!({ "url": "https://r.example/" }),
        session(wide, emblem_engine::agent_access::AgentMode::Dev),
    )?;
    let r: TabId = serde_json::from_value(opened["id"].clone())?;
    assert_eq!(w.state().space_holding(r), Some(SpaceId::FIRST));
    assert_eq!(w.state().strip.selected, Some(p), "in the background");
    let err = w
        .exec(
            "tab.new",
            json!({}),
            session(only_agent, emblem_engine::agent_access::AgentMode::Dev),
        )
        .expect_err("its only space is gone");
    assert_eq!(err.message, cmds::AGENT_NO_SPACE);
    // An approval after the delete does not bring the old one back to the old session.
    approve(&mut w)?;
    assert_eq!(
        probe_ids(
            &mut w,
            session(only_agent, emblem_engine::agent_access::AgentMode::Dev)
        )?,
        Vec::<u64>::new()
    );
    Ok(())
}

/// MCP 3d-ii: plain test-world script calls (no grant) are exactly as ADR-009 has them: the strip
/// on screen, private tabs and downloads included, no `space` in the probe, `tab.new` in the space
/// on screen, and no Agent Space made, whatever they call.
#[test]
fn plain_test_world_calls_are_not_scoped() -> Res<()> {
    let mut t = origin_test_world()?;
    t.ui(
        "settings.set",
        json!({ "key": "flags.spaces", "value": true }),
    )?;
    t.ui("space.new", json!({ "name": "Work" }))?;
    t.ui("space.enter", json!({ "space": SpaceId::FIRST }))?;
    let p = t.open(json!({ "url": "https://p.example/" }))?;
    let private = t.open(json!({ "url": "https://secret.example/", "private": true }))?;
    let probe = t.script("window.probe", json!({}))?;
    let ids: Vec<u64> = probe["tabs"]
        .as_array()
        .ok_or("no tabs")?
        .iter()
        .filter_map(|t| t["id"].as_u64())
        .collect();
    assert!(ids.contains(&p.0) && ids.contains(&private.0), "{ids:?}");
    assert!(probe["tabs"][0].get("space").is_none());
    let opened = t.script("tab.new", json!({ "url": "https://q.example/" }))?;
    let q: TabId = serde_json::from_value(opened["id"].clone())?;
    assert_eq!(t.state().space_holding(q), Some(SpaceId::FIRST));
    assert_eq!(
        t.script(
            "agent.requestSession",
            json!({ "client": "x", "mode": "dev" })
        )?,
        json!({ "session": 0, "mode": "test" })
    );
    act(&mut t, p, Call::script())?;
    assert!(agent_space_of(&t).is_none());
    Ok(())
}

/// MCP 3d-ii, the scope's half of "agent input never reaches Emblem's own UI": with a session
/// approved in its default scope (the Agent Space) and another ask waiting, no command of the
/// registry, on any surface, with params that name a space or look like a decision with spaces
/// (a whole `agentSessionDecided` event for `tab.webEvent` among them), widens the session's
/// scope, approves the ask, or shows the session a tab of Personal. Only the person's click in the
/// sheet chooses spaces, and only before the session begins.
#[test]
fn no_command_widens_a_sessions_scope() -> Res<()> {
    use emblem_engine::agent_access::{AgentGrant, AgentMode};
    let ids: Vec<&'static str> = cmds::all().iter().flatten().map(|s| s.id()).collect();
    for id in ids {
        let mut w = origin_world()?;
        w.ui(
            "settings.set",
            json!({ "key": "flags.spaces", "value": true }),
        )?;
        let p = w.open(json!({ "url": "https://p.example/" }))?;
        let session = session_of(&approve_with(&mut w, AgentMode::Dev, &[])?)?;
        let agent = agent_space_of(&w).ok_or("no Agent Space")?.id;
        let waiting = w.pending(
            "agent.requestSession",
            json!({ "client": "claude-code", "mode": "dev" }),
            Call::script(),
        )?;
        let decision = json!({
            "type": "agentSessionDecided",
            "reply": waiting.0,
            "approved": "dev",
            "once": false,
            "spaces": [1],
        });
        let candidates = [
            json!({}),
            json!({ "spaces": [1], "space": 1, "session": session }),
            json!({ "id": p.0, "space": 1 }),
            json!({ "tab": p.0, "space": 1 }),
            json!({ "event": decision }),
        ];
        for params in candidates {
            for call in [
                Call::script(),
                Call::script_for_agent(AgentGrant::approved(session, AgentMode::Dev)),
                Call::internal(),
                Call::ui(),
                Call::ui_with_gesture(),
            ] {
                let _ = w
                    .engine
                    .execute(id, params.clone(), call, &mut w.web, &mut w.host);
            }
        }
        let scope = w.engine.agent_scope_of(session);
        assert!(
            scope.is_none_or(|scope| scope == &BTreeSet::from([agent])),
            "`{id}` widened the scope: {scope:?}"
        );
        assert!(
            !w.answers(waiting).into_iter().any(Result::is_ok),
            "`{id}` approved an agent session"
        );
        let seen = probe_ids(&mut w, session_call(session))?;
        assert!(!seen.contains(&p.0), "`{id}` showed Personal's tab");
    }
    Ok(())
}

fn session_call(id: u64) -> Call {
    session(id, emblem_engine::agent_access::AgentMode::Dev)
}

/// A test world is unchanged by 3c-i: a session at once, in test mode, and the app is never asked.
#[test]
fn agent_session_in_a_test_world_needs_no_person() -> Res<()> {
    let mut t = World::test_world()?;
    let got = t.script(
        "agent.requestSession",
        json!({ "client": "claude-code", "mode": "dev" }),
    )?;
    assert_eq!(got, json!({ "session": 0, "mode": "test" }));
    assert!(agent_asks(&t).is_empty());
    assert_eq!(t.count(|e| matches!(e, Effect::Timer { .. })), 0);
    Ok(())
}

/// ADR-009 (Slice 0b): `agent.capabilities` reports the engine's declared capabilities on SCRIPT
/// and is refused on UI; Phase 1 `agent.*` skeletons answer `Unavailable` ("not built yet").
#[test]
fn agent_capabilities_and_phase1_skeletons() -> Res<()> {
    let caps = emblem_engine::Capabilities {
        engine: emblem_engine::EngineKind::WebKit,
        isolated_world: true,
        agent_snapshot: true,
        ..Default::default()
    };
    let mut w = World::new()?;
    w.web = FakeWeb::with_caps(caps);
    // UI surface is refused for SCRIPT-only `agent.*` commands.
    let ui_err = w.ui("agent.capabilities", json!({}));
    assert_eq!(ui_err.map_err(|e| e.code), Err(ErrorCode::SurfaceDenied));

    let got = w.script("agent.capabilities", json!({}))?;
    assert_eq!(got["engine"], "webkit");
    assert_eq!(got["os"], std::env::consts::OS);
    assert_eq!(got["mode"], "real");
    assert_eq!(got["capabilities"]["isolated_world"], true);
    assert_eq!(got["capabilities"]["agent_snapshot"], true);
    assert_eq!(got["capabilities"]["agent_frames"], false);
    assert_eq!(got["capabilities"]["agent_trusted_input"], false);
    assert_eq!(got["capabilities"]["agent_js_input"], false);
    assert_eq!(got["capabilities"]["agent_screenshot_marks"], false);
    assert_eq!(got["capabilities"]["agent_network_bodies"], false);
    assert_eq!(got["capabilities"]["agent_console_native"], false);

    // Test world reports mode "test".
    let mut tw = World::test_world()?;
    let tw_got = tw.script("agent.capabilities", json!({}))?;
    assert_eq!(tw_got["mode"], "test");

    // Phase 1 commands still gated on test worlds in the engine.
    let test_world_only_cmds = [
        ("agent.snapshot", json!({ "id": 1 })),
        (
            "agent.act",
            json!({ "id": 1, "ref_id": "e1", "action": "click" }),
        ),
        (
            "agent.fillForm",
            json!({ "id": 1, "fields": [{ "ref_id": "e1", "value": "hi" }] }),
        ),
        ("agent.waitFor", json!({ "id": 1, "condition": "load" })),
        ("agent.handleDialog", json!({ "id": 1, "accept": true })),
        ("agent.findRefs", json!({ "id": 1, "query": "ok" })),
    ];
    // Real (non-test) world: every `agent.*` command except `agent.capabilities` is refused by
    // the engine's availability gate before running, even when called on the SCRIPT surface.
    let registry = Registry::build(cmds::all())?;
    let real_state = BrowserState::default();
    assert!(
        registry
            .get("agent.capabilities")
            .ok_or("no agent.capabilities")?
            .is_available(&real_state)
            .is_ok()
    );
    for (id, params) in &test_world_only_cmds {
        let disabled = registry
            .get(id)
            .ok_or_else(|| format!("no `{id}`"))?
            .is_available(&real_state)
            .unwrap_err();
        assert_eq!(disabled.code, ErrorCode::Unavailable, "{id}");
        assert_eq!(disabled.message, cmds::AGENT_TEST_WORLD_ONLY, "{id}");

        let real_err = w.script(id, params.clone()).unwrap_err();
        assert_eq!(real_err.code, ErrorCode::Unavailable, "{id}");
        assert_eq!(real_err.message, cmds::AGENT_TEST_WORLD_ONLY, "{id}");
    }

    // Test world: all Phase 1 `agent.*` commands are now live (1a–1e) on SCRIPT only, while UI
    // surface is still denied.
    for (id, params) in &test_world_only_cmds {
        let ui_denied = tw.ui(id, params.clone());
        assert_eq!(
            ui_denied.map_err(|e| e.code),
            Err(ErrorCode::SurfaceDenied),
            "{id}"
        );
        let err = tw.script(id, params.clone()).unwrap_err();
        assert_ne!(
            err.message,
            cmds::AGENT_TEST_WORLD_ONLY,
            "{id} should pass test-world availability gate"
        );
    }
    Ok(())
}

/// ADR-009 Slice 1a: `agent.snapshot` capability check, param validation, pending Eval/Timer
/// lifecycle, typed `AgentSnapshotOutput`, stale-ref error mapping, host-side `max_chars`
/// truncation, timeout, and tab-close cancellation.
#[test]
fn agent_snapshot_lifecycle_validation_and_truncation() -> Res<()> {
    // 1. Engine without `agent_snapshot` capability refuses cleanly.
    let mut no_cap = World::test_world()?;
    let opened_nc = no_cap.script("tab.new", json!({ "url": "https://example.test/" }))?;
    let nc_tab = opened_nc["id"].as_u64().ok_or("tab id")?;
    let err = no_cap
        .script("agent.snapshot", json!({ "id": nc_tab }))
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Unavailable);

    // Enable `agent_snapshot` capability before opening the tab so `FakeWeb` tracks its view.
    let mut w = World::test_world()?;
    w.web = FakeWeb::with_caps(emblem_engine::Capabilities {
        engine: emblem_engine::EngineKind::WebKit,
        isolated_world: true,
        agent_snapshot: true,
        ..Default::default()
    });
    let opened = w.script("tab.new", json!({ "url": "https://example.test/" }))?;
    let tab_id = opened["id"].as_u64().ok_or("tab id")?;

    // 2. Parameter validation.
    for bad in [
        json!({ "id": tab_id, "max_chars": 0 }),
        json!({ "id": tab_id, "max_chars": cmds::MAX_SNAPSHOT_CHARS + 1 }),
        json!({ "id": tab_id, "ref_id": "bad" }),
        json!({ "id": tab_id, "ref_id": "e0" }),
        json!({ "id": tab_id, "frame": "bad" }),
        json!({ "id": tab_id, "since": "bad" }),
    ] {
        let e = w.script("agent.snapshot", bad).unwrap_err();
        assert_eq!(e.code, ErrorCode::BadParams);
    }
    // Non-main frame requires `agent_frames` capability.
    let e = w
        .script("agent.snapshot", json!({ "id": tab_id, "frame": "f1" }))
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::Unavailable);

    // 3. Pending lifecycle: AgentSnapshot + Timer -> EvalResult -> typed AgentSnapshotOutput.
    let pending = w.engine.execute(
        "agent.snapshot",
        json!({ "id": tab_id, "mode": "interactive", "max_chars": 500 }),
        Call::script(),
        &mut w.web,
        &mut w.host,
    )?;
    let Outcome::Pending(reply) = pending else {
        return Err("expected Pending".into());
    };
    assert!(w.web.applied.iter().any(|e| matches!(
        e,
        Effect::AgentSnapshot { tab, reply: r, .. } if *tab == TabId(tab_id) && *r == reply
    )));
    assert!(w.web.applied.iter().any(|e| matches!(
        e,
        Effect::Timer { reply: r, after_ms } if *r == reply && *after_ms == cmds::SNAPSHOT_TIMEOUT_MS
    )));
    let payload = json!({
        "snapshot_id": "s1",
        "url": "https://example.test/",
        "title": "Test",
        "mode": "interactive",
        "tree": "- button \"Go\" [ref=e1]",
        "ref_count": 1,
        "truncated": false
    })
    .to_string();
    w.web_event(WebEvent::EvalResult {
        reply,
        value: Ok(payload),
    })?;
    let delivered = w
        .host
        .replies
        .iter()
        .find(|(r, _)| *r == reply)
        .ok_or("missing reply")?
        .1
        .clone()?;
    let parsed: cmds::AgentSnapshotOutput = serde_json::from_value(delivered)?;
    assert_eq!(parsed.snapshot_id, "s1");
    assert_eq!(parsed.mode, cmds::SnapshotMode::Interactive);
    assert_eq!(parsed.ref_count, 1);
    assert!(!parsed.truncated);

    // 4. Stale ref maps to NotFound with STALE_REF_MESSAGE.
    let Outcome::Pending(stale_reply) = w.engine.execute(
        "agent.snapshot",
        json!({ "id": tab_id, "ref_id": "e99" }),
        Call::script(),
        &mut w.web,
        &mut w.host,
    )?
    else {
        return Err("expected Pending".into());
    };
    w.web_event(WebEvent::EvalResult {
        reply: stale_reply,
        value: Ok(json!({ "error": cmds::STALE_REF_MESSAGE }).to_string()),
    })?;
    let stale_err = w
        .host
        .replies
        .iter()
        .find(|(r, _)| *r == stale_reply)
        .ok_or("missing stale reply")?
        .1
        .as_ref()
        .unwrap_err();
    assert_eq!(stale_err.code, ErrorCode::NotFound);
    assert_eq!(
        stale_err.message,
        format!(
            "{}. The page the tab shows now (https://example.test/) does not have that element: the page changed, or the ref is from another page.",
            cmds::STALE_REF_MESSAGE
        )
    );

    // 5. Host-side max_chars backstop truncates and adds marker.
    let Outcome::Pending(cut_reply) = w.engine.execute(
        "agent.snapshot",
        json!({ "id": tab_id, "max_chars": 20 }),
        Call::script(),
        &mut w.web,
        &mut w.host,
    )?
    else {
        return Err("expected Pending".into());
    };
    let big = json!({
        "snapshot_id": "s2",
        "url": "https://example.test/",
        "title": "Test",
        "mode": "full",
        "tree": "a".repeat(100),
        "ref_count": 0,
        "truncated": false
    })
    .to_string();
    w.web_event(WebEvent::EvalResult {
        reply: cut_reply,
        value: Ok(big),
    })?;
    let cut_val = w
        .host
        .replies
        .iter()
        .find(|(r, _)| *r == cut_reply)
        .ok_or("missing cut reply")?
        .1
        .clone()?;
    let cut_out: cmds::AgentSnapshotOutput = serde_json::from_value(cut_val)?;
    assert!(cut_out.truncated);
    assert!(cut_out.tree.contains("truncated at 20 chars"));

    // 6. Timeout resolves with ErrorCode::Timeout.
    let Outcome::Pending(to_reply) = w.engine.execute(
        "agent.snapshot",
        json!({ "id": tab_id }),
        Call::script(),
        &mut w.web,
        &mut w.host,
    )?
    else {
        return Err("expected Pending".into());
    };
    w.web_event(WebEvent::TimerFired { reply: to_reply })?;
    let to_err = w
        .host
        .replies
        .iter()
        .find(|(r, _)| *r == to_reply)
        .ok_or("missing timeout reply")?
        .1
        .as_ref()
        .unwrap_err();
    assert_eq!(to_err.code, ErrorCode::Timeout);

    Ok(())
}

/// ADR-009 Slice 1b: multi-frame snapshot stitching, `frame` filtering, host-side `since` diffs,
/// and cache invalidation on navigation (`WebEvent::Committed`).
#[test]
fn agent_snapshot_frames_and_since_diffs() -> Res<()> {
    let mut w = World::test_world()?;
    w.web = FakeWeb::with_caps(emblem_engine::Capabilities {
        engine: emblem_engine::EngineKind::WebKit,
        isolated_world: true,
        agent_snapshot: true,
        agent_frames: true,
        ..Default::default()
    });
    let opened = w.script("tab.new", json!({ "url": "https://shop.test/" }))?;
    let tab_id = opened["id"].as_u64().ok_or("tab id")?;

    // 1. Multi-frame envelope stitches child frames into tree and sums ref_count.
    let Outcome::Pending(r1) = w.engine.execute(
        "agent.snapshot",
        json!({ "id": tab_id }),
        Call::script(),
        &mut w.web,
        &mut w.host,
    )?
    else {
        return Err("expected Pending".into());
    };
    let multi_payload = json!({
        "main": {
            "snapshot_id": "s1",
            "url": "https://shop.test/",
            "title": "Checkout",
            "mode": "interactive",
            "tree": "- button \"Continue\" [ref=e1]",
            "ref_count": 1,
            "truncated": false
        },
        "frames": [
            {
                "frame_id": "f1",
                "snapshot": {
                    "snapshot_id": "s1",
                    "url": "https://pay.test/card",
                    "title": "Payment",
                    "mode": "interactive",
                    "tree": "- button \"Authorize\" [ref=f1:e1]",
                    "ref_count": 1,
                    "truncated": false
                }
            }
        ]
    })
    .to_string();
    w.web_event(WebEvent::EvalResult {
        reply: r1,
        value: Ok(multi_payload.clone()),
    })?;
    let out1: cmds::AgentSnapshotOutput = serde_json::from_value(
        w.host
            .replies
            .iter()
            .find(|(r, _)| *r == r1)
            .ok_or("r1")?
            .1
            .clone()?,
    )?;
    assert_eq!(out1.snapshot_id, "s1");
    assert_eq!(out1.ref_count, 2);
    assert_eq!(out1.frames.len(), 1);
    assert_eq!(out1.frames[0].frame_id, "f1");
    assert!(out1.tree.contains("- iframe \"Payment\" [frame=f1]"));
    assert!(out1.tree.contains("  - button \"Authorize\" [ref=f1:e1]"));

    // 2. `since: "s1"` with identical payload -> changed=false, "(no changes)".
    let Outcome::Pending(r2) = w.engine.execute(
        "agent.snapshot",
        json!({ "id": tab_id, "since": "s1" }),
        Call::script(),
        &mut w.web,
        &mut w.host,
    )?
    else {
        return Err("expected Pending".into());
    };
    w.web_event(WebEvent::EvalResult {
        reply: r2,
        value: Ok(multi_payload),
    })?;
    let out2: cmds::AgentSnapshotOutput = serde_json::from_value(
        w.host
            .replies
            .iter()
            .find(|(r, _)| *r == r2)
            .ok_or("r2")?
            .1
            .clone()?,
    )?;
    assert_eq!(out2.snapshot_id, "s2");
    assert_eq!(out2.since.as_deref(), Some("s1"));
    assert_eq!(out2.changed, Some(false));
    assert_eq!(out2.tree, "(no changes)");

    // 3. `since: "s2"` after a change -> compact diff with `- ` and `+ `.
    let Outcome::Pending(r3) = w.engine.execute(
        "agent.snapshot",
        json!({ "id": tab_id, "since": "s2" }),
        Call::script(),
        &mut w.web,
        &mut w.host,
    )?
    else {
        return Err("expected Pending".into());
    };
    let changed_payload = json!({
        "main": {
            "snapshot_id": "s3",
            "url": "https://shop.test/",
            "title": "Checkout",
            "mode": "interactive",
            "tree": "- button \"Place order\" [ref=e2]",
            "ref_count": 1,
            "truncated": false
        },
        "frames": [
            {
                "frame_id": "f1",
                "snapshot": {
                    "snapshot_id": "s3",
                    "url": "https://pay.test/card",
                    "title": "Payment",
                    "mode": "interactive",
                    "tree": "- button \"Authorize\" [ref=f1:e1]",
                    "ref_count": 1,
                    "truncated": false
                }
            }
        ]
    })
    .to_string();
    w.web_event(WebEvent::EvalResult {
        reply: r3,
        value: Ok(changed_payload.clone()),
    })?;
    let out3: cmds::AgentSnapshotOutput = serde_json::from_value(
        w.host
            .replies
            .iter()
            .find(|(r, _)| *r == r3)
            .ok_or("r3")?
            .1
            .clone()?,
    )?;
    assert_eq!(out3.since.as_deref(), Some("s2"));
    assert_eq!(out3.changed, Some(true));
    assert!(out3.tree.contains("- - button \"Continue\" [ref=e1]"));
    assert!(out3.tree.contains("+ - button \"Place order\" [ref=e2]"));

    // 4. Navigation clears cached snapshots so `since: "s3"` answers NotFound (stale-snapshot).
    w.web_event(WebEvent::Committed {
        tab: TabId(tab_id),
        url: url("https://shop.test/done")?,
    })?;
    let Outcome::Pending(r4) = w.engine.execute(
        "agent.snapshot",
        json!({ "id": tab_id, "since": "s3" }),
        Call::script(),
        &mut w.web,
        &mut w.host,
    )?
    else {
        return Err("expected Pending".into());
    };
    w.web_event(WebEvent::EvalResult {
        reply: r4,
        value: Ok(changed_payload),
    })?;
    let stale_snap = w
        .host
        .replies
        .iter()
        .find(|(r, _)| *r == r4)
        .ok_or("r4")?
        .1
        .as_ref()
        .unwrap_err();
    assert_eq!(stale_snap.code, ErrorCode::NotFound);
    assert_eq!(stale_snap.message, cmds::STALE_SNAPSHOT_MESSAGE);

    // 5. Unknown frame error maps to NotFound with FRAME_NOT_FOUND_MESSAGE.
    let Outcome::Pending(r5) = w.engine.execute(
        "agent.snapshot",
        json!({ "id": tab_id, "frame": "f9" }),
        Call::script(),
        &mut w.web,
        &mut w.host,
    )?
    else {
        return Err("expected Pending".into());
    };
    w.web_event(WebEvent::EvalResult {
        reply: r5,
        value: Ok(json!({ "error": cmds::FRAME_NOT_FOUND_MESSAGE }).to_string()),
    })?;
    let fnf = w
        .host
        .replies
        .iter()
        .find(|(r, _)| *r == r5)
        .ok_or("r5")?
        .1
        .as_ref()
        .unwrap_err();
    assert_eq!(fnf.code, ErrorCode::NotFound);
    assert_eq!(fnf.message, cmds::FRAME_NOT_FOUND_MESSAGE);

    Ok(())
}

/// ADR-009 Slice 1c: `agent.act` capability check, parameter validation, pending `Effect::AgentAct`
/// lifecycle, one-line result + diff against cached snapshot, `is_trusted: false`, stale-ref and
/// timeout handling.
#[test]
fn agent_act_lifecycle_validation_and_diff() -> Res<()> {
    // 1. Engine without input capability refuses cleanly.
    let mut no_cap = World::test_world()?;
    let opened_nc = no_cap.script("tab.new", json!({ "url": "https://example.test/" }))?;
    let nc_tab = opened_nc["id"].as_u64().ok_or("tab id")?;
    let err = no_cap
        .script(
            "agent.act",
            json!({ "id": nc_tab, "ref_id": "e1", "action": "click" }),
        )
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Unavailable);

    // 2. Enable snapshot + JS input.
    let mut w = World::test_world()?;
    w.web = FakeWeb::with_caps(emblem_engine::Capabilities {
        engine: emblem_engine::EngineKind::WebKit,
        isolated_world: true,
        agent_snapshot: true,
        agent_frames: true,
        agent_js_input: true,
        ..Default::default()
    });
    let opened = w.script("tab.new", json!({ "url": "https://example.test/" }))?;
    let tab_id = opened["id"].as_u64().ok_or("tab id")?;

    // Parameter validation.
    for bad in [
        json!({ "id": tab_id, "ref_id": "bad", "action": "click" }),
        json!({ "id": tab_id, "ref_id": "e1", "action": "fill" }),
        json!({ "id": tab_id, "ref_id": "e1", "action": "select" }),
        json!({ "id": tab_id, "ref_id": "e1", "action": "press" }),
        json!({ "id": tab_id, "ref_id": "e1", "action": "press", "keys": "" }),
    ] {
        let e = w.script("agent.act", bad).unwrap_err();
        assert_eq!(e.code, ErrorCode::BadParams);
    }

    // Seed prior snapshot s1.
    let Outcome::Pending(s1_reply) = w.engine.execute(
        "agent.snapshot",
        json!({ "id": tab_id }),
        Call::script(),
        &mut w.web,
        &mut w.host,
    )?
    else {
        return Err("expected Pending".into());
    };
    w.web_event(WebEvent::EvalResult {
        reply: s1_reply,
        value: Ok(json!({
            "snapshot_id": "s1",
            "url": "https://example.test/",
            "title": "Shop",
            "mode": "interactive",
            "tree": "- checkbox \"Agree\" [ref=e1]",
            "ref_count": 1,
            "truncated": false
        })
        .to_string()),
    })?;

    // 3. Act on e1 -> returns summary, is_trusted: false, and diff against s1.
    let Outcome::Pending(act_reply) = w.engine.execute(
        "agent.act",
        json!({ "id": tab_id, "ref_id": "e1", "action": "check", "checked": true }),
        Call::script(),
        &mut w.web,
        &mut w.host,
    )?
    else {
        return Err("expected Pending".into());
    };
    assert!(w.web.applied.iter().any(|e| matches!(
        e,
        Effect::AgentAct { tab, reply: r, .. } if *tab == TabId(tab_id) && *r == act_reply
    )));
    let act_payload = json!({
        "act": {
            "summary": "checked checkbox \"Agree\" [ref=e1]",
            "is_trusted": false,
            "navigated": false
        },
        "snapshot": {
            "snapshot_id": "s2",
            "url": "https://example.test/",
            "title": "Shop",
            "mode": "interactive",
            "tree": "- checkbox \"Agree\" [ref=e1] [checked]",
            "ref_count": 1,
            "truncated": false
        }
    })
    .to_string();
    w.web_event(WebEvent::EvalResult {
        reply: act_reply,
        value: Ok(act_payload),
    })?;
    let out: cmds::AgentActOutput = serde_json::from_value(
        w.host
            .replies
            .iter()
            .find(|(r, _)| *r == act_reply)
            .ok_or("act reply")?
            .1
            .clone()?,
    )?;
    assert_eq!(out.summary, "checked checkbox \"Agree\" [ref=e1]");
    assert!(!out.is_trusted);
    assert!(out.changed);
    assert!(!out.navigated);
    assert!(!out.dialog_opened);
    assert!(
        out.diff
            .contains("+ - checkbox \"Agree\" [ref=e1] [checked]")
    );

    // 4. Stale ref returns NotFound.
    let Outcome::Pending(stale_reply) = w.engine.execute(
        "agent.act",
        json!({ "id": tab_id, "ref_id": "e99", "action": "click" }),
        Call::script(),
        &mut w.web,
        &mut w.host,
    )?
    else {
        return Err("expected Pending".into());
    };
    w.web_event(WebEvent::EvalResult {
        reply: stale_reply,
        value: Ok(json!({ "error": cmds::STALE_REF_MESSAGE }).to_string()),
    })?;
    let stale_err = w
        .host
        .replies
        .iter()
        .find(|(r, _)| *r == stale_reply)
        .ok_or("stale reply")?
        .1
        .as_ref()
        .unwrap_err();
    assert_eq!(stale_err.code, ErrorCode::NotFound);
    assert!(
        stale_err.message.starts_with(cmds::STALE_REF_MESSAGE)
            && stale_err.message.contains("https://example.test/"),
        "{}",
        stale_err.message
    );

    // 5. The tab went to another page: the message names that one.
    w.web_event(WebEvent::Committed {
        tab: TabId(tab_id),
        url: SiteUrl::parse("https://example.test/dashboard")?,
    })?;
    let gone = w.pending(
        "agent.act",
        json!({ "id": tab_id, "ref_id": "e1", "action": "click" }),
        Call::script(),
    )?;
    w.web_event(WebEvent::EvalResult {
        reply: gone,
        value: Ok(json!({ "error": cmds::STALE_REF_MESSAGE }).to_string()),
    })?;
    assert_eq!(
        answer_of(&w, gone)?
            .ok_or("no answer")?
            .expect_err("stale")
            .message,
        format!(
            "{}. The page the tab shows now (https://example.test/dashboard) does not have that element: the page changed, or the ref is from another page.",
            cmds::STALE_REF_MESSAGE
        )
    );

    Ok(())
}

/// `agent.act` says where the tab was when it answered: a page that changed its address after the
/// click was looked at is `navigated`, one still on its way is `loading`, and a frame's address
/// before the click is not the tab's.
#[test]
fn an_act_says_where_the_tab_is_when_it_answers() -> Res<()> {
    let (mut w, s, shop) = shop_world(false)?;
    let before = "https://shop.example/checkout";
    for (url_before, now, moved) in [
        (json!(before), before, false),
        (json!("https://SHOP.example/checkout"), before, false),
        (json!(before), "https://shop.example/edit", true),
        (Value::Null, "https://shop.example/edit", false),
    ] {
        for loading in [false, true] {
            w.pending(
                "agent.act",
                json!({ "id": shop.0, "ref_id": "e1", "action": "hover" }),
                act_call(s),
            )
            .map(|outer| {
                let reply = acts_sent(&w).last().map(|(reply, _)| *reply);
                (outer, reply)
            })
            .map_err(Into::into)
            .and_then(|(outer, reply)| -> Res<()> {
                if loading {
                    w.web_event(WebEvent::Committed {
                        tab: shop,
                        url: SiteUrl::parse(before)?,
                    })?;
                } else {
                    w.web_event(WebEvent::LoadFinished { tab: shop })?;
                }
                let mut said: Value = serde_json::from_str(&act_payload("hovered"))?;
                said["act"]["url_before"] = url_before.clone();
                said["snapshot"]["url"] = json!(now);
                w.web_event(WebEvent::EvalResult {
                    reply: reply.ok_or("not sent")?,
                    value: Ok(said.to_string()),
                })?;
                let got = answer_of(&w, outer)?.ok_or("no answer")??;
                assert_eq!(got["navigated"], moved, "{url_before} {now}");
                assert_eq!(got["url"], now);
                assert_eq!(got["loading"], loading);
                Ok(())
            })?;
        }
    }
    Ok(())
}

/// ADR-009 Slice 1e: explicit input caps (value <= 16 KiB, keys <= 64 chars, fields <= 100),
/// `agent.fillForm`, `agent.waitFor`, `agent.handleDialog`, `agent.findRefs`, and obscured error.
#[test]
fn agent_slice_1e_caps_fill_form_wait_for_handle_dialog_and_find_refs() -> Res<()> {
    let mut w = World::test_world()?;
    w.web = FakeWeb::with_caps(emblem_engine::Capabilities {
        engine: emblem_engine::EngineKind::WebKit,
        isolated_world: true,
        agent_snapshot: true,
        agent_frames: true,
        agent_js_input: true,
        agent_trusted_input: true,
        ..Default::default()
    });
    let opened = w.script("tab.new", json!({ "url": "https://example.test/" }))?;
    let tab_id = opened["id"].as_u64().ok_or("tab id")?;

    // 1. Input caps on agent.act & agent.fillForm.
    let big_val = "x".repeat(cmds::MAX_ACT_VALUE_BYTES + 1);
    let big_val_err = w
        .script(
            "agent.act",
            json!({ "id": tab_id, "ref_id": "e1", "action": "fill", "value": big_val }),
        )
        .unwrap_err();
    assert_eq!(big_val_err.code, ErrorCode::BadParams);

    let long_keys = "a".repeat(cmds::MAX_ACT_KEYS_CHARS + 1);
    let long_keys_err = w
        .script(
            "agent.act",
            json!({ "id": tab_id, "ref_id": "e1", "action": "press", "keys": long_keys }),
        )
        .unwrap_err();
    assert_eq!(long_keys_err.code, ErrorCode::BadParams);

    let too_many_fields: Vec<Value> = (1..=cmds::MAX_FILL_FORM_FIELDS + 1)
        .map(|i| json!({ "ref_id": format!("e{i}"), "value": "v" }))
        .collect();
    let fields_err = w
        .script(
            "agent.fillForm",
            json!({ "id": tab_id, "fields": too_many_fields }),
        )
        .unwrap_err();
    assert_eq!(fields_err.code, ErrorCode::BadParams);

    // 2. agent.fillForm lifecycle + diff.
    let Outcome::Pending(fill_reply) = w.engine.execute(
        "agent.fillForm",
        json!({
            "id": tab_id,
            "fields": [
                { "ref_id": "e1", "value": "ada@example.test" },
                { "ref_id": "e2", "value": "s3cr3t" }
            ]
        }),
        Call::script(),
        &mut w.web,
        &mut w.host,
    )?
    else {
        return Err("expected Pending for fillForm".into());
    };
    let fill_payload = json!({
        "fill": {
            "results": [
                { "ref_id": "e1", "ok": true, "summary": "filled textbox \"Email\" [ref=e1] with \"ada@example.test\"", "error": null },
                { "ref_id": "e2", "ok": true, "summary": "filled textbox \"Password\" [ref=e2] with \"•••\"", "error": null }
            ]
        },
        "snapshot": {
            "snapshot_id": "s1",
            "url": "https://example.test/",
            "title": "Form",
            "mode": "interactive",
            "tree": "- textbox \"Email\" [ref=e1] [value=\"ada@example.test\"]\n- textbox \"Password\" [ref=e2] [value=\"•••\"]",
            "ref_count": 2,
            "truncated": false
        }
    });
    w.web_event(WebEvent::EvalResult {
        reply: fill_reply,
        value: Ok(fill_payload.to_string()),
    })?;
    let fill_out: cmds::AgentFillFormOutput = serde_json::from_value(
        w.host
            .replies
            .iter()
            .find(|(r, _)| *r == fill_reply)
            .ok_or("fill reply")?
            .1
            .clone()?,
    )?;
    assert_eq!(fill_out.results.len(), 2);
    assert!(fill_out.results[1].summary.contains("•••"));
    assert!(!fill_out.results[1].summary.contains("s3cr3t"));
    assert!(fill_out.changed);

    // 3. agent.waitFor validation + lifecycle.
    let bad_wait = w
        .script(
            "agent.waitFor",
            json!({ "id": tab_id, "condition": "text" }),
        )
        .unwrap_err();
    assert_eq!(bad_wait.code, ErrorCode::BadParams);

    let Outcome::Pending(wait_reply) = w.engine.execute(
        "agent.waitFor",
        json!({ "id": tab_id, "condition": "text", "value": "Order confirmed", "timeout_ms": 2000 }),
        Call::script(),
        &mut w.web,
        &mut w.host,
    )?
    else {
        return Err("expected Pending for waitFor".into());
    };
    w.web_event(WebEvent::EvalResult {
        reply: wait_reply,
        value: Ok(json!({ "met": true, "timed_out": false, "elapsed_ms": 125 }).to_string()),
    })?;
    let wait_out: cmds::AgentWaitForOutput = serde_json::from_value(
        w.host
            .replies
            .iter()
            .find(|(r, _)| *r == wait_reply)
            .ok_or("wait reply")?
            .1
            .clone()?,
    )?;
    assert_eq!(wait_out.condition, cmds::AgentWaitCondition::Text);
    assert!(wait_out.met);
    assert!(!wait_out.timed_out);

    // 4. agent.handleDialog: NotFound when empty, handles prompt with text, refuses CertError.
    let no_dlg = w
        .script(
            "agent.handleDialog",
            json!({ "id": tab_id, "accept": true }),
        )
        .unwrap_err();
    assert_eq!(no_dlg.code, ErrorCode::NotFound);

    w.web_event(WebEvent::Dialog {
        tab: TabId(tab_id),
        id: DialogId(10),
        origin: SiteUrl::parse("https://example.test")?,
        kind: DialogKind::Prompt {
            message: "Your name?".to_owned(),
            default: "Ada".to_owned(),
        },
    })?;
    let handled: cmds::AgentHandleDialogOutput = serde_json::from_value(w.script(
        "agent.handleDialog",
        json!({ "id": tab_id, "accept": true, "text": "Grace" }),
    )?)?;
    assert!(handled.handled);
    assert_eq!(handled.kind, "prompt");
    assert_eq!(handled.message, "Your name?");
    assert!(w.web.applied.iter().any(|e| matches!(
        e,
        Effect::AnswerDialog {
            id: DialogId(10),
            answer: DialogAnswer::Text(t),
        } if t == "Grace"
    )));

    w.web_event(WebEvent::Dialog {
        tab: TabId(tab_id),
        id: DialogId(11),
        origin: SiteUrl::parse("https://example.test")?,
        kind: DialogKind::CertError {
            summary: "self-signed".to_owned(),
        },
    })?;
    let cert_refused = w
        .script(
            "agent.handleDialog",
            json!({ "id": tab_id, "accept": true }),
        )
        .unwrap_err();
    assert_eq!(cert_refused.code, ErrorCode::Unavailable);

    // 5. agent.findRefs: multi-frame merging + max_results truncation.
    let Outcome::Pending(find_reply) = w.engine.execute(
        "agent.findRefs",
        json!({ "id": tab_id, "query": "pay", "max_results": 2 }),
        Call::script(),
        &mut w.web,
        &mut w.host,
    )?
    else {
        return Err("expected Pending for findRefs".into());
    };
    let find_payload = json!({
        "main": {
            "matches": [
                { "ref_id": "e1", "role": "button", "name": "Pay now", "value": null }
            ],
            "count": 1,
            "truncated": false
        },
        "frames": [
            {
                "matches": [
                    { "ref_id": "f1:e2", "role": "textbox", "name": "Payment card", "value": "•••" },
                    { "ref_id": "f1:e3", "role": "button", "name": "Pay later", "value": null }
                ],
                "count": 2,
                "truncated": false
            }
        ]
    });
    w.web_event(WebEvent::EvalResult {
        reply: find_reply,
        value: Ok(find_payload.to_string()),
    })?;
    let find_out: cmds::AgentFindRefsOutput = serde_json::from_value(
        w.host
            .replies
            .iter()
            .find(|(r, _)| *r == find_reply)
            .ok_or("find reply")?
            .1
            .clone()?,
    )?;
    assert_eq!(find_out.count, 3);
    assert_eq!(find_out.matches.len(), 2);
    assert!(find_out.truncated);
    assert_eq!(find_out.matches[1].value.as_deref(), Some("•••"));
    Ok(())
}

/// `agent.waitFor {condition: load}` right after `tab.navigate`: the old document is still there
/// and already complete, so asking the page would answer at once (`elapsed_ms: 0`) and the next
/// snapshot would name elements of the document that goes. While a navigation is under way
/// (`Tab::loading`, what `tab.wait` reads) the engine waits for the new document's load itself.
#[test]
fn wait_for_load_after_a_navigation_waits_for_the_new_document() -> Res<()> {
    let mut w = World::test_world()?;
    w.web = FakeWeb::with_caps(agent_caps());
    let opened = w.script("tab.new", json!({ "url": "https://shop.test/" }))?;
    let tab = TabId(opened["id"].as_u64().ok_or("tab id")?);
    w.web_event(WebEvent::LoadFinished { tab })?;
    let asked_page = |w: &World| {
        w.web
            .applied
            .iter()
            .filter(|e| matches!(e, Effect::AgentWaitFor { .. }))
            .count()
    };
    let load_out = |w: &World, reply: ReplyId| -> Res<cmds::AgentWaitForOutput> {
        let [Ok(v)] = w.answers(reply)[..] else {
            return Err(format!("expected one answer, got {:?}", w.answers(reply)).into());
        };
        Ok(serde_json::from_value(v.clone())?)
    };

    // A loaded tab: the page is asked, as before.
    let reply = w.pending(
        "agent.waitFor",
        json!({ "id": tab.0, "condition": "load" }),
        Call::script(),
    )?;
    assert_eq!(asked_page(&w), 1);
    w.web_event(WebEvent::EvalResult {
        reply,
        value: Ok(json!({ "met": true, "timed_out": false, "elapsed_ms": 0 }).to_string()),
    })?;
    assert!(load_out(&w, reply)?.met);

    // Navigate, then wait: not answered from the old document, nor at the commit.
    w.script(
        "tab.navigate",
        json!({ "id": tab.0, "url": "https://shop.test/next" }),
    )?;
    let reply = w.pending(
        "agent.waitFor",
        json!({ "id": tab.0, "condition": "load", "timeout_ms": 5_000 }),
        Call::script(),
    )?;
    assert_eq!(asked_page(&w), 1, "the old document is not asked");
    assert_eq!(
        w.web.applied.last(),
        Some(&Effect::Timer {
            after_ms: 5_000,
            reply
        })
    );
    assert!(w.answers(reply).is_empty());
    w.clock.advance(300);
    w.web_event(WebEvent::Committed {
        tab,
        url: url("https://shop.test/next")?,
    })?;
    assert!(
        w.answers(reply).is_empty(),
        "not before the commit, nor at it"
    );
    // Another tab's load is not this one's.
    let other = w.script(
        "tab.new",
        json!({ "url": "https://other.test/", "background": true }),
    )?;
    w.web_event(WebEvent::LoadFinished {
        tab: TabId(other["id"].as_u64().ok_or("other id")?),
    })?;
    assert!(w.answers(reply).is_empty());
    w.clock.advance(400);
    w.web_event(WebEvent::LoadFinished { tab })?;
    assert_eq!(
        load_out(&w, reply)?,
        cmds::AgentWaitForOutput {
            condition: cmds::AgentWaitCondition::Load,
            met: true,
            timed_out: false,
            elapsed_ms: 700,
        }
    );
    // Its timer fires later: nothing more is said.
    w.web_event(WebEvent::TimerFired { reply })?;
    assert_eq!(w.answers(reply).len(), 1);
    // Loaded now: the next wait asks the page again.
    let reply = w.pending(
        "agent.waitFor",
        json!({ "id": tab.0, "condition": "load" }),
        Call::script(),
    )?;
    assert_eq!(asked_page(&w), 2);
    w.web_event(WebEvent::EvalResult {
        reply,
        value: Ok(json!({ "met": true, "timed_out": false, "elapsed_ms": 0 }).to_string()),
    })?;

    // Other conditions still ask the page while it loads.
    w.script(
        "tab.navigate",
        json!({ "id": tab.0, "url": "https://shop.test/a" }),
    )?;
    let reply = w.pending(
        "agent.waitFor",
        json!({ "id": tab.0, "condition": "text", "value": "Order" }),
        Call::script(),
    )?;
    assert_eq!(asked_page(&w), 3);
    w.web_event(WebEvent::EvalResult {
        reply,
        value: Ok(json!({ "met": true, "timed_out": false, "elapsed_ms": 5 }).to_string()),
    })?;

    // The load does not end in time: the page wait's own timeout answer.
    let reply = w.pending(
        "agent.waitFor",
        json!({ "id": tab.0, "condition": "load", "timeout_ms": 1_500 }),
        Call::script(),
    )?;
    w.web_event(WebEvent::TimerFired { reply })?;
    assert_eq!(
        load_out(&w, reply)?,
        cmds::AgentWaitForOutput {
            condition: cmds::AgentWaitCondition::Load,
            met: false,
            timed_out: true,
            elapsed_ms: 1_500,
        }
    );
    w.web_event(WebEvent::LoadFinished { tab })?;
    assert_eq!(w.answers(reply).len(), 1, "the late load says nothing more");

    // A crash or a closed tab ends the wait, as for `tab.wait`.
    w.script(
        "tab.navigate",
        json!({ "id": tab.0, "url": "https://shop.test/b" }),
    )?;
    let reply = w.pending(
        "agent.waitFor",
        json!({ "id": tab.0, "condition": "load" }),
        Call::script(),
    )?;
    w.web_event(WebEvent::ContentCrashed { tab })?;
    let [Err(e)] = w.answers(reply)[..] else {
        return Err("expected one error".into());
    };
    assert_eq!(e.code, ErrorCode::WebEngine);
    let c = w.script(
        "tab.new",
        json!({ "url": "https://c.test/", "background": true }),
    )?;
    let c = TabId(c["id"].as_u64().ok_or("c id")?);
    let reply = w.pending(
        "agent.waitFor",
        json!({ "id": c.0, "condition": "load" }),
        Call::script(),
    )?;
    w.ui("tab.close", json!({ "id": c.0 }))?;
    let [Err(e)] = w.answers(reply)[..] else {
        return Err("expected one error".into());
    };
    assert_eq!(e.code, ErrorCode::NotFound);
    Ok(())
}

/// ADR-009 Slice 1f: `page.screenshot { marks, ref_id }` requires a test world and the
/// `agent_screenshot_marks` capability, validates `ref_id`, and emits `Effect::AgentScreenshot`
/// while plain `page.screenshot` keeps emitting `Effect::Screenshot`.
#[test]
fn page_screenshot_marks_requires_test_world_and_capability() -> Res<()> {
    // 1. Real world refuses `marks: true` with AGENT_TEST_WORLD_ONLY.
    let mut real = World::new()?;
    let opened_r = real.script("tab.new", json!({ "url": "https://example.test/" }))?;
    let real_tab = opened_r["id"].as_u64().ok_or("tab id")?;
    let real_err = real
        .script(
            "page.screenshot",
            json!({ "id": real_tab, "name": "marks.png", "marks": true }),
        )
        .unwrap_err();
    assert_eq!(real_err.code, ErrorCode::Unavailable);
    assert_eq!(real_err.message, cmds::AGENT_TEST_WORLD_ONLY);

    // 2. Test world without capability refuses `marks: true`.
    let mut no_cap = World::test_world()?;
    let opened_nc = no_cap.script("tab.new", json!({ "url": "https://example.test/" }))?;
    let nc_tab = opened_nc["id"].as_u64().ok_or("tab id")?;
    let cap_err = no_cap
        .script(
            "page.screenshot",
            json!({ "id": nc_tab, "name": "marks.png", "marks": true }),
        )
        .unwrap_err();
    assert_eq!(cap_err.code, ErrorCode::Unavailable);

    // 3. Test world with capability emits Effect::AgentScreenshot and validates ref_id.
    let mut w = World::test_world()?;
    w.web = FakeWeb::with_caps(emblem_engine::Capabilities {
        engine: emblem_engine::EngineKind::WebKit,
        isolated_world: true,
        agent_snapshot: true,
        agent_screenshot_marks: true,
        ..Default::default()
    });
    let opened = w.script("tab.new", json!({ "url": "https://example.test/" }))?;
    let tab_id = opened["id"].as_u64().ok_or("tab id")?;

    let bad_ref = w
        .script(
            "page.screenshot",
            json!({ "id": tab_id, "name": "bad.png", "ref_id": "f1:e1" }),
        )
        .unwrap_err();
    assert_eq!(bad_ref.code, ErrorCode::BadParams);

    let Outcome::Pending(reply) = w.engine.execute(
        "page.screenshot",
        json!({ "id": tab_id, "name": "marked.png", "marks": true, "ref_id": "e1" }),
        Call::script(),
        &mut w.web,
        &mut w.host,
    )?
    else {
        return Err("expected Pending".into());
    };
    assert!(w.web.applied.iter().any(|e| matches!(
        e,
        Effect::AgentScreenshot {
            tab,
            name,
            marks: true,
            ref_id: Some(rid),
            reply: r,
        } if *tab == TabId(tab_id) && name == "marked.png" && rid == "e1" && *r == reply
    )));
    w.web_event(WebEvent::ScreenshotDone { reply, ok: true })?;
    let done = w
        .host
        .replies
        .iter()
        .find(|(r, _)| *r == reply)
        .ok_or("reply")?
        .1
        .clone()?;
    assert_eq!(done, Value::Null);
    Ok(())
}

/// Phase 2b: `agent.consoleMessages`, `agent.networkRequests`, and `agent.networkRequest` ingest
/// `WebEvent::AgentConsole` / `WebEvent::AgentNetwork` into bounded redacted caches in test worlds
/// only, and `body != none` gates on `agent_network_bodies`.
#[test]
fn agent_console_and_network_diagnostics_work_in_test_worlds_only() -> Res<()> {
    // 1. Real world refuses all three commands with AGENT_TEST_WORLD_ONLY.
    let mut real = World::new()?;
    for (cmd, params) in [
        ("agent.consoleMessages", json!({ "id": 1 })),
        ("agent.networkRequests", json!({ "id": 1 })),
        (
            "agent.networkRequest",
            json!({ "id": 1, "request_id": "r1" }),
        ),
    ] {
        let err = real.script(cmd, params).err().ok_or("expected refusal")?;
        assert_eq!(err.code, ErrorCode::Unavailable);
        assert_eq!(err.message, cmds::AGENT_TEST_WORLD_ONLY);
    }

    // 2. Test world ingests console + network events, redacts secrets, and serves queries.
    let mut w = World::test_world()?;
    w.web.caps.agent_console_native = true;
    w.web.caps.agent_network_bodies = true;
    let opened = w.script("tab.new", json!({ "url": "http://127.0.0.1/" }))?;
    let tab_id = opened["id"].as_u64().ok_or("tab id")?;
    let tab = TabId(tab_id);
    w.web_event(WebEvent::AgentConsole {
        tab,
        entry: cmds::ConsoleEntry {
            seq: 0,
            level: "error".into(),
            text: "failed with Bearer supersecret12345".into(),
            source: Some("console".into()),
            url: Some("http://127.0.0.1/app.js?token=abc".into()),
            line: Some(42),
            column: Some(5),
            stack: None,
            timestamp_ms: 1000,
        },
    })?;
    w.web_event(WebEvent::AgentNetwork {
        tab,
        entry: Box::new(cmds::NetworkEntry {
            seq: 0,
            id: "r1".into(),
            method: "POST".into(),
            url: "http://127.0.0.1/api?api_key=topsecret".into(),
            resource_type: "Fetch".into(),
            status: Some(422),
            status_text: Some("Unprocessable".into()),
            mime_type: Some("application/json".into()),
            request_headers: vec![("Authorization".into(), "Bearer supersecret12345".into())],
            response_headers: vec![("Set-Cookie".into(), "sid=hidden".into())],
            encoded_data_length: Some(64),
            duration_ms: Some(12),
            failed: true,
            error_text: Some("net::ERR_FAILED".into()),
            blocked_reason: Some("origin".into()),
            cors_error: Some("MissingAllowOriginHeader".into()),
            from_cache: false,
            started_ms: 1000,
            source: "cdp".into(),
            shim_request_body: None,
            shim_response_body: None,
        }),
    })?;

    let c_val = w.script("agent.consoleMessages", json!({ "id": 1 }))?;
    assert_eq!(c_val["total"], 1);
    assert_eq!(c_val["native"], true);
    let msg_text = c_val["messages"][0]["text"].as_str().ok_or("text")?;
    assert!(!msg_text.contains("supersecret12345"));
    assert!(msg_text.contains("•••"));

    let n_val = w.script(
        "agent.networkRequests",
        json!({ "id": 1, "failed_only": true }),
    )?;
    assert_eq!(n_val["total"], 1);
    assert_eq!(n_val["bodies_supported"], true);
    assert_eq!(
        n_val["requests"][0]["cors_error"],
        "MissingAllowOriginHeader"
    );
    assert_eq!(
        n_val["requests"][0]["url"],
        "http://127.0.0.1/api?api_key=•••"
    );

    // Body fetch emits Effect::AgentNetworkBody and redacts returned body tokens.
    let Outcome::Pending(reply) = w.engine.execute(
        "agent.networkRequest",
        json!({ "id": 1, "request_id": "r1", "body": "response" }),
        Call::script(),
        &mut w.web,
        &mut w.host,
    )?
    else {
        return Err("expected pending AgentNetworkBody".into());
    };
    assert!(w.web.applied.iter().any(|e| matches!(
        e,
        Effect::AgentNetworkBody {
            request_id,
            reply: r,
            ..
        } if request_id == "r1" && *r == reply
    )));
    w.web_event(WebEvent::EvalResult {
        reply,
        value: Ok(json!({
            "response_body": "{\"error\":\"bad\",\"token\":\"Bearer supersecret99999\"}",
            "truncated": false
        })
        .to_string()),
    })?;
    let body_ans = w
        .host
        .replies
        .iter()
        .find(|(r, _)| *r == reply)
        .ok_or("reply")?
        .1
        .clone()?;
    let resp_body = body_ans["response_body"].as_str().ok_or("response_body")?;
    assert!(!resp_body.contains("supersecret99999"));
    assert!(resp_body.contains("•••"));
    assert_eq!(body_ans["request"]["request_headers"][0][1], "•••");
    assert_eq!(body_ans["request"]["response_headers"][0][1], "•••");

    // 3. When agent_network_bodies is false (macOS), body != none is refused with Unavailable.
    w.web.caps.agent_network_bodies = false;
    let unavail = w
        .script(
            "agent.networkRequest",
            json!({ "id": 1, "request_id": "r1", "body": "response" }),
        )
        .err()
        .ok_or("expected unavailable")?;
    assert_eq!(unavail.code, ErrorCode::Unavailable);

    // 4. Phase 2d: opt-in page-world shim on macOS ingests console + fetch/XHR bodies, redacts
    //    secrets, and surfaces tamper detection.
    w.web.caps.agent_console_native = false;
    let Outcome::Pending(shim_reply) = w.engine.execute(
        "agent.enableShim",
        json!({ "id": tab_id, "enabled": true }),
        Call::script(),
        &mut w.web,
        &mut w.host,
    )?
    else {
        return Err("expected pending AgentPageShim".into());
    };
    w.web_event(WebEvent::EvalResult {
        reply: shim_reply,
        value: Ok(json!({
            "enabled": true,
            "active": true,
            "tampered": true,
            "tampered_apis": ["window.fetch"],
            "console": [
                { "level": "error", "text": "shim err Bearer supersecret77777", "source": "shim" }
            ],
            "network": [
                {
                    "id": "wk-shim-1",
                    "method": "POST",
                    "url": "http://127.0.0.1/login?token=abc",
                    "resource_type": "Fetch",
                    "status": 422,
                    "response_headers": [["Set-Cookie", "sid=secret"]],
                    "duration_ms": 15,
                    "failed": true,
                    "request_body": "{\"pass\":\"Bearer supersecret88888\"}",
                    "response_body": "{\"detail\":\"bad input\"}"
                }
            ]
        })
        .to_string()),
    })?;
    let shim_out = w
        .host
        .replies
        .iter()
        .find(|(r, _)| *r == shim_reply)
        .ok_or("shim reply")?
        .1
        .clone()?;
    assert_eq!(shim_out["active"], true);
    assert_eq!(shim_out["tampered"], true);
    assert_eq!(shim_out["detectable_by_page"], true);
    assert_eq!(shim_out["drained_console"], 1);
    assert_eq!(shim_out["drained_network"], 1);

    // Shim-captured body is readable via agent.networkRequest on macOS and redacted!
    let shim_req = w.script(
        "agent.networkRequest",
        json!({ "id": tab_id, "request_id": "wk-shim-1", "body": "both" }),
    )?;
    assert!(
        !shim_req["request_body"]
            .as_str()
            .ok_or("req_body")?
            .contains("supersecret88888")
    );
    assert_eq!(shim_req["response_body"], "{\"detail\":\"bad input\"}");

    // 5. Phase 2e: agent.storage redacts cookies (always "•••") and sensitive localStorage keys.
    let Outcome::Pending(st_reply) = w.engine.execute(
        "agent.storage",
        json!({ "id": tab_id, "kind": "cookies" }),
        Call::script(),
        &mut w.web,
        &mut w.host,
    )?
    else {
        return Err("expected pending AgentStorage".into());
    };
    w.web_event(WebEvent::EvalResult {
        reply: st_reply,
        value: Ok(json!({
            "kind": "cookies",
            "origin": "127.0.0.1",
            "entries": [{
                "name": "sid",
                "value": "raw-cookie-should-never-leak",
                "value_len": 28,
                "domain": "127.0.0.1",
                "path": "/",
                "secure": false,
                "http_only": true
            }],
            "total": 1,
            "truncated": false
        })
        .to_string()),
    })?;
    let st_out = w
        .host
        .replies
        .iter()
        .find(|(r, _)| *r == st_reply)
        .ok_or("storage reply")?
        .1
        .clone()?;
    assert_eq!(st_out["entries"][0]["value"], "•••");
    assert_eq!(st_out["entries"][0]["http_only"], true);

    // 6. Phase 2f: agent.pageInfo runs in isolated world via Effect::Eval and redacts URLs.
    let Outcome::Pending(pi_reply) = w.engine.execute(
        "agent.pageInfo",
        json!({ "id": tab_id }),
        Call::script(),
        &mut w.web,
        &mut w.host,
    )?
    else {
        return Err("expected pending AgentPageInfo".into());
    };
    w.web_event(WebEvent::EvalResult {
        reply: pi_reply,
        value: Ok(json!({
            "url": "http://127.0.0.1/app?access_token=secret123",
            "title": "Demo",
            "ready_state": "complete",
            "frames": [{ "index": 0, "src": "http://127.0.0.1/sub?api_key=k", "name": "", "title": "", "same_origin": true }],
            "frameworks": [{ "name": "React", "version": "19.0.0", "signal": "[data-reactroot]" }],
            "bundler": "vite",
            "scripts": [{ "src": "http://127.0.0.1/@vite/client?token=t", "inline": false, "module": true, "async_attr": false, "defer": false, "has_source_map_hint": false }],
            "source_maps": { "inline_hints": 1, "scripts_scanned": 1, "detected": ["app.js.map"] },
            "web_vitals": { "ttfb_ms": 12, "fcp_ms": 40, "lcp_ms": 80, "cls": 0.01, "dom_content_loaded_ms": 30, "load_ms": 55 }
        })
        .to_string()),
    })?;
    let pi_out = w
        .host
        .replies
        .iter()
        .find(|(r, _)| *r == pi_reply)
        .ok_or("pageInfo reply")?
        .1
        .clone()?;
    assert_eq!(pi_out["url"], "http://127.0.0.1/app?access_token=•••");
    assert_eq!(
        pi_out["frames"][0]["src"],
        "http://127.0.0.1/sub?api_key=•••"
    );
    assert_eq!(pi_out["frameworks"][0]["name"], "React");
    assert_eq!(pi_out["bundler"], "vite");
    assert_eq!(pi_out["web_vitals"]["lcp_ms"], 80);
    Ok(())
}

/// R3 (P4 decision 13): no `vault.*` command is on the script surface, and a script that names one
/// of the window's is refused at the surface, before its flag or its params are looked at.
#[test]
fn vault_commands_are_never_on_the_script_surface() -> Res<()> {
    let registry = Registry::build(cmds::all())?;
    let vault: Vec<_> = registry
        .iter()
        .filter(|s| s.id().starts_with("vault."))
        .collect();
    assert_eq!(vault.len(), 16);
    let mut w = World::test_world()?;
    // The flag on, so a refusal can only be the surface's.
    w.ui(
        "settings.set",
        json!({ "key": "flags.passwords", "value": true }),
    )?;
    for spec in vault {
        let id = spec.id();
        assert!(!spec.surfaces().contains(Surface::Script), "{id}");
        if !spec.surfaces().contains(Surface::Ui) {
            continue;
        }
        for example in spec.examples() {
            let got = w.script(id, example.params.clone());
            assert_eq!(
                got.map_err(|e| e.code),
                Err(ErrorCode::SurfaceDenied),
                "{id}"
            );
        }
    }
    Ok(())
}

/// R6 (P4 decision 14): with the `passwords` flag off every vault command answers `Unavailable`
/// and says where the switch is; `vault.fill` also needs a web engine that can fill.
#[test]
fn vault_commands_are_unavailable_until_the_flag_is_on() -> Res<()> {
    let mut w = World::test_world()?;
    let off = w.exec("vault.load", json!({}), Call::ui());
    let off = off.err().ok_or("vault.load ran with the flag off")?;
    assert_eq!(off.code, ErrorCode::Unavailable);
    assert!(off.message.contains("turn on Passwords"), "{}", off.message);
    let indexed = w.internal("vault.indexLoaded", json!({ "entries": [] }));
    assert!(
        indexed
            .err()
            .is_some_and(|e| e.message.contains("turn on Passwords"))
    );
    w.ui(
        "settings.set",
        json!({ "key": "flags.passwords", "value": true }),
    )?;
    // On: past the flag.
    w.exec("vault.load", json!({}), Call::ui())?;
    // `vault.fill` without the capability: refused for that, even with the flag on.
    let fill = w.exec("vault.fill", json!({ "login": 1 }), Call::ui_with_gesture());
    let fill = fill.err().ok_or("vault.fill ran with no forms world")?;
    assert_eq!(fill.code, ErrorCode::Unavailable);
    assert!(fill.message.contains("cannot fill"), "{}", fill.message);
    Ok(())
}

/// A script never reads an internal page (P4 threat model: `emblem://passwords` among them):
/// `page.text` and `page.screenshot` answer `Unavailable` for its tab, as for every internal page.
#[test]
fn page_text_and_screenshot_refuse_internal_pages() -> Res<()> {
    let mut w = World::test_world()?;
    for page in ["passwords", "settings", "history"] {
        let id = open_page(&mut w, page)?;
        assert_eq!(w.life(id)?, Life::Internal, "{page}");
        for (cmd, params) in [
            ("page.text", json!({ "id": id.0 })),
            ("page.screenshot", json!({ "id": id.0, "name": "p.png" })),
        ] {
            let got = w.script(cmd, params);
            assert_eq!(
                got.map_err(|e| e.code),
                Err(ErrorCode::Unavailable),
                "{cmd} on {page}"
            );
        }
    }
    // The passwords page is the one with that URL and title.
    let id = open_page(&mut w, "passwords")?;
    assert_eq!(
        w.tab(id)?.url.as_ref().map(|u| u.as_str().to_owned()),
        Some("emblem://passwords".to_owned())
    );
    assert_eq!(w.tab(id)?.title, "Passwords");
    Ok(())
}

/// A test world with tabs 1 (selected, Active), 2 and 3 (records), and tab 4 closed, so every
/// example has something to act on. `session.restore` runs on an empty one.
fn example_world(id: &str) -> Res<World> {
    let mut w = if id.starts_with("update.") {
        World::updates_world()?
    } else if id.starts_with("vault.") {
        vault_example_world()?
    } else if id.starts_with("data.") {
        // A web engine that can empty its stores (#8).
        World::with_state(BrowserState {
            world_is_test: true,
            kill_for_test: true,
            can_clear_site_data: true,
            ..BrowserState::default()
        })?
    } else {
        World::test_world()?
    };
    if id.starts_with("agent.") {
        w.web = FakeWeb::with_caps(emblem_engine::Capabilities {
            engine: emblem_engine::EngineKind::Fake,
            isolated_world: true,
            agent_snapshot: true,
            agent_frames: true,
            agent_js_input: true,
            agent_trusted_input: true,
            ..Default::default()
        });
    }
    if id == "tab.mute" {
        // A web engine that can mute (#6).
        w.web = FakeWeb::with_caps(emblem_engine::Capabilities {
            mute: true,
            ..Default::default()
        });
    }
    if id.starts_with("session.") {
        return Ok(w);
    }
    let urls = pages(4);
    w.restore(&unpinned(&urls), Some(0))?;
    w.ui("tab.close", json!({ "id": 4 }))?;
    if id.starts_with("split.") && !matches!(id, "split.open" | "split.join") {
        // Tabs 1 and 3 are a pair on screen.
        w.ui("split.join", json!({ "tab": 1, "with": 3, "side": "left" }))?;
    }
    if id.starts_with("popup.") {
        // Tab 1 has a blocked pop-up.
        w.web_event(opened(TabId(1), 0, "https://ads.example/", false)?)?;
    }
    if id.starts_with("dialog.") {
        // Tab 1's page waits on an alert (1) and a prompt (2).
        w.web_event(alert_on(TabId(1), 1, "hi")?)?;
        w.web_event(WebEvent::Dialog {
            tab: TabId(1),
            id: DialogId(2),
            kind: DialogKind::Prompt {
                message: "name?".to_owned(),
                default: String::new(),
            },
            origin: url("https://site-1.example/")?,
        })?;
    }
    if id.starts_with("history.") {
        // Tab 1 has visited a page the examples name.
        w.web_event(WebEvent::Committed {
            tab: TabId(1),
            url: url("https://history.example/page")?,
        })?;
    }
    if id.starts_with("curtain.") {
        // Tab 1 is on the page the examples name; the examples that act on what is hidden find a
        // rule there, and `curtain.finish` finds a pick on the page (its token is the first reply).
        w.web_event(WebEvent::Committed {
            tab: TabId(1),
            url: url("https://news.example/front")?,
        })?;
        if id == "curtain.remove" {
            w.script(
                "curtain.hideForTest",
                json!({ "id": 1, "selector": "#newsletter", "label": "div Sign up" }),
            )?;
        }
        if id == "curtain.finish" {
            w.pending("curtain.pick", json!({ "id": 1 }), Call::ui())?;
        }
    }
    if id == "zoom.remove" {
        // Tab 1 is on the site the examples name, zoomed.
        w.web_event(WebEvent::Committed {
            tab: TabId(1),
            url: url("https://news.example/front")?,
        })?;
        w.ui("page.zoom", json!({ "step": "in" }))?;
    }
    if id == "update.finish" {
        // A check is out, so there is something for its answer to end.
        w.pending("update.checkNow", json!({}), Call::ui())?;
    }
    if id.starts_with("bookmark.") {
        // Tab 2 is bookmarked (id 3), and an empty folder "Reading" (id 4) waits beside it, so
        // the examples that name an id have something to act on. Tab 1 is not bookmarked.
        w.ui("bookmark.add", json!({ "tab": 2 }))?;
        w.ui("bookmark.newFolder", json!({ "title": "Reading" }))?;
    }
    if id.starts_with("vault.") {
        vault_example_flow(&mut w)?;
    }
    if id.starts_with("download.") {
        // Tab 1 downloads file 1: running, or paused for `download.resume`.
        w.web_event(started(TabId(1), 1, "f.bin")?)?;
        if id == "download.resume" {
            w.ui("download.pause", json!({ "id": 1 }))?;
        }
        if id == "download.keep" || id == "download.openInEdge" {
            let tab = w.state().strip.selected;
            w.web_event(WebEvent::DownloadHeld {
                id: DownloadId(1),
                tab,
            })?;
        }
    }
    Ok(w)
}

/// The vault's examples (P4): a test world with the `passwords` flag on, a web engine that can
/// fill, and "https://never.example" on the Never list.
fn vault_example_world() -> Res<World> {
    let mut settings = Settings::default();
    settings.flags.passwords = true;
    World::with_state(BrowserState {
        world_is_test: true,
        kill_for_test: true,
        has_sign_in_forms: true,
        settings,
        vault: emblem_domain::VaultState {
            never: ["https://never.example".to_owned()].into(),
            ..emblem_domain::VaultState::default()
        },
        ..BrowserState::default()
    })
}

/// On tab 1 (`https://site-1.example`): two saved sign-ins (1 `t4-user`, 2 `t4-other`); a sign-in
/// as `t4-new` that worked (hold 7, the save prompt is up); one as `t4-user` that worked and is
/// being compared (hold 8); then the password box of the next page has the caret and its offer
/// has been up for 600 ms.
fn vault_example_flow(w: &mut World) -> Res<()> {
    use emblem_domain::vault::FieldKind;
    use emblem_primitives::{HoldId, Username};
    use emblem_testkit::{sign_in_checked, sign_in_field, sign_in_sent};
    let user = |s: &str| Username::new(s).ok_or("a username");
    w.internal(
        "vault.indexLoaded",
        json!({ "entries": [
            { "id": 1, "site": "https://site-1.example", "user": "t4-user", "lastUsedS": null },
            { "id": 2, "site": "https://site-1.example", "user": "t4-other", "lastUsedS": 5 },
        ] }),
    )?;
    let login = url("https://site-1.example/login")?;
    let home = url("https://site-1.example/home")?;
    for (name, hold) in [("t4-new", 7), ("t4-user", 8)] {
        w.web_event(sign_in_sent(
            TabId(1),
            login.clone(),
            user(name)?,
            HoldId(hold),
        ))?;
        w.web_event(WebEvent::Committed {
            tab: TabId(1),
            url: home.clone(),
        })?;
        w.web_event(sign_in_checked(TabId(1), HoldId(hold), false))?;
    }
    w.web_event(sign_in_field(TabId(1), home, FieldKind::Password, true))?;
    w.clock.advance(600);
    Ok(())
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
            } else if spec.surfaces().contains(Surface::Ui)
                && spec.access() == emblem_engine::Access::Gesture
            {
                // A gesture command's example is the press it documents (P4: the vault's).
                Call::ui_with_gesture()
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

// ---- internal pages (P3 Task 1) ----------------------------------------------------------------

/// `page.open {page}` from the window; the id of the page's tab.
fn open_page(w: &mut World, page: &str) -> Res<TabId> {
    let out = w.ui("page.open", json!({ "page": page }))?;
    Ok(serde_json::from_value(out["id"].clone())?)
}

/// The effects the web engine got for `tab` from `from` on (its index in `applied`).
fn effects_for(w: &World, tab: TabId, from: usize) -> Vec<Effect> {
    w.web.applied[from..]
        .iter()
        .filter(|e| match e {
            Effect::CreateView { tab: t, .. }
            | Effect::DestroyView { tab: t, .. }
            | Effect::RestoreView { tab: t }
            | Effect::Navigate { tab: t, .. }
            | Effect::Reload { tab: t }
            | Effect::Back { tab: t }
            | Effect::Forward { tab: t }
            | Effect::Eval { tab: t, .. }
            | Effect::Screenshot { tab: t, .. } => *t == tab,
            _ => false,
        })
        .cloned()
        .collect()
}

#[test]
fn internal_tab_never_gets_a_view() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let b = w.open(json!({ "url": "https://b.example/", "background": true }))?;
    let from = w.web.applied.len();

    // Opened: selected, Internal, no view.
    let h = open_page(&mut w, "history")?;
    assert_eq!(w.selected(), Some(h));
    assert_eq!(w.life(h)?, Life::Internal);
    assert_eq!(w.tab(h)?.url, Some(url("emblem://history")?));
    assert_eq!(w.tab(h)?.title, "History");
    assert_eq!(w.tab(h)?.surface, None);

    // Selected away and back, by every way there is.
    w.ui("tab.select", json!({ "id": a.0 }))?;
    w.ui("tab.select", json!({ "id": h.0 }))?;
    w.ui("tab.selectNext", json!({}))?;
    w.ui("tab.selectPrev", json!({}))?;
    assert_eq!(w.selected(), Some(h));
    // Reloaded, and asked to move in its history.
    w.ui("tab.reload", json!({}))?;
    assert_eq!(code(w.ui("tab.back", json!({})))?, ErrorCode::Unavailable);
    assert_eq!(
        code(w.ui("tab.forward", json!({})))?,
        ErrorCode::Unavailable
    );

    // Hours pass, selected and not, under every pressure.
    w.clock.set(10 * SLEEP_AFTER);
    w.internal("tabs.tick", json!({}))?;
    for level in ["warning", "critical", "normal"] {
        w.internal("tabs.memoryPressure", json!({ "level": level }))?;
    }
    w.ui("tab.select", json!({ "id": a.0 }))?;
    w.clock.set(20 * SLEEP_AFTER);
    w.internal("tabs.tick", json!({}))?;
    w.internal("tabs.memoryPressure", json!({ "level": "critical" }))?;
    assert_eq!(w.life(h)?, Life::Internal);
    // The web tab off screen did sleep: the tick ran.
    assert_eq!(w.life(b)?, Life::Sleeping);

    // Selected again after all that, then closed and reopened.
    w.ui("tab.select", json!({ "id": h.0 }))?;
    w.ui("tab.close", json!({ "id": h.0 }))?;
    w.ui("tab.reopen", json!({}))?;
    assert_eq!(w.selected(), Some(h));
    assert_eq!(w.life(h)?, Life::Internal);

    // Not one effect for the internal tab in all of it.
    assert_eq!(effects_for(&w, h, from), []);
    Ok(())
}

#[test]
fn page_open_reuses_existing_tab() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let h = open_page(&mut w, "history")?;
    assert_eq!(w.ids(), [a.0, h.0]);

    // Again, from the page itself and from another tab: the same tab, selected.
    assert_eq!(open_page(&mut w, "history")?, h);
    w.ui("tab.select", json!({ "id": a.0 }))?;
    assert_eq!(open_page(&mut w, "history")?, h);
    assert_eq!(w.selected(), Some(h));
    assert_eq!(w.ids(), [a.0, h.0]);

    // Another page is another tab, opened after the selected one.
    w.ui("tab.select", json!({ "id": a.0 }))?;
    let s = open_page(&mut w, "settings")?;
    assert_ne!(s, h);
    assert_eq!(w.ids(), [a.0, s.0, h.0]);
    assert_eq!(w.selected(), Some(s));
    let d = open_page(&mut w, "downloads")?;
    let bm = open_page(&mut w, "bookmarks")?;
    for (id, page) in [(d, "downloads"), (bm, "bookmarks")] {
        assert_eq!(w.life(id)?, Life::Internal);
        assert_eq!(w.tab(id)?.url, Some(url(&format!("emblem://{page}"))?));
    }

    // `tab.new` and `field.submit` with a page's URL find the same tab.
    w.ui("tab.select", json!({ "id": a.0 }))?;
    assert_eq!(w.open(json!({ "url": "emblem://history" }))?, h);
    assert_eq!(w.selected(), Some(h));
    w.ui("tab.select", json!({ "id": a.0 }))?;
    let out = w.ui("field.submit", json!({ "text": "emblem://settings" }))?;
    assert_eq!(out["id"], json!(s.0));
    assert_eq!(w.selected(), Some(s));
    // The tab the person typed in still has its page.
    assert_eq!(w.tab(a)?.url, Some(url("https://a.example/")?));
    assert_eq!(w.life(a)?, Life::Background);
    assert_eq!(w.state().strip.tabs.len(), 5);

    // Only the four pages; the reader is opened from its tab (Task 12).
    for bad in [
        json!({ "page": "reader" }),
        json!({ "page": "evil" }),
        json!({}),
    ] {
        assert_eq!(
            code(w.ui("page.open", bad.clone()))?,
            ErrorCode::BadParams,
            "{bad}"
        );
    }
    // The window's only.
    assert_eq!(
        code(w.script("page.open", json!({ "page": "history" })))?,
        ErrorCode::SurfaceDenied
    );
    Ok(())
}

/// The Welcome page (`emblem://welcome`): `page.open` opens it as any page (Internal, no view,
/// titled, selected), and sets the first-run marker `welcome_shown` as it opens, saved like any
/// other setting, once: opening it again writes nothing more.
#[test]
fn page_open_welcome_opens_the_page() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    assert!(!w.state().settings.welcome_shown);
    let from = w.web.applied.len();

    let id = open_page(&mut w, "welcome")?;
    assert_ne!(id, a);
    assert_eq!(w.selected(), Some(id));
    assert_eq!(w.life(id)?, Life::Internal);
    assert_eq!(w.tab(id)?.url, Some(url("emblem://welcome")?));
    assert_eq!(w.tab(id)?.title, "Welcome");
    assert!(!w.tab(id)?.private);
    assert_eq!(effects_for(&w, id, from), []);

    // The marker is set on open, and written.
    assert!(w.state().settings.welcome_shown);
    let written = |w: &World| {
        w.host
            .persisted
            .iter()
            .filter(|r| matches!(r, Record::Settings(s) if s.welcome_shown))
            .count()
    };
    assert_eq!(written(&w), 1);

    // Again (Emblem > Welcome…): the same tab, and no second write.
    w.ui("tab.select", json!({ "id": a.0 }))?;
    assert_eq!(open_page(&mut w, "welcome")?, id);
    assert_eq!(w.selected(), Some(id));
    assert_eq!(written(&w), 1);
    // Closed and opened again: a new tab, the marker as it was.
    w.ui("tab.close", json!({ "id": id.0 }))?;
    let again = open_page(&mut w, "welcome")?;
    assert_eq!(w.tab(again)?.title, "Welcome");
    assert_eq!(written(&w), 1);
    // The window's only, as every page.
    assert_eq!(
        code(w.script("page.open", json!({ "page": "welcome" })))?,
        ErrorCode::SurfaceDenied
    );
    Ok(())
}

/// QA: the first launch showed the Welcome page next to an empty blank tab. The launch of a new
/// profile is `session.restore` of nothing (one blank tab) and then `page.open welcome` from the
/// window: Welcome now takes that blank tab, and the window has one tab.
#[test]
fn the_first_launch_shows_welcome_in_the_blank_tab_it_restored() -> Res<()> {
    let mut w = World::new()?;
    w.restore(&[], None)?;
    assert_eq!(w.ids(), [1]);
    let id = open_page(&mut w, "welcome")?;
    assert_eq!(id, TabId(1), "Welcome took the blank tab");
    assert_eq!(w.ids(), [1]);
    assert_eq!(w.selected(), Some(id));
    assert_eq!(w.life(id)?, Life::Internal);
    assert_eq!(w.tab(id)?.url, Some(url("emblem://welcome")?));
    assert_eq!(w.tab(id)?.title, "Welcome");
    assert!(w.state().settings.welcome_shown);
    // No view was made for it, and nothing was closed (Reopen Closed Tab has no blank tab).
    assert!(w.web.applied.is_empty(), "{:?}", w.web.applied);
    assert!(w.state().strip.closed.is_empty());
    // Skip closes the page: the window is left with a blank tab, as after any last close.
    w.ui("tab.close", json!({ "id": id.0 }))?;
    assert_eq!(w.ids().len(), 1);
    let left = w.state().strip.selected_tab().ok_or("no tab")?;
    assert!(left.is_blank());
    Ok(())
}

/// Welcome replaces nothing the person has: only a lone, selected, untouched, non-private blank
/// tab, and only for Welcome.
#[test]
fn welcome_never_replaces_a_tab_that_is_not_a_lone_blank_one() -> Res<()> {
    // A blank tab and a page: Welcome opens next to them.
    let mut w = World::new()?;
    w.restore(&[], None)?;
    w.ui("tab.new", json!({ "url": "https://a.example/" }))?;
    w.ui("tab.select", json!({ "id": 1 }))?;
    let id = open_page(&mut w, "welcome")?;
    assert_ne!(id, TabId(1));
    assert_eq!(w.ids().len(), 3);
    assert_eq!(w.tab(TabId(1))?.url, None);

    // One tab with a page in it.
    let mut w = World::new()?;
    w.restore(&[("https://a.example/", false)], Some(0))?;
    let id = open_page(&mut w, "welcome")?;
    assert_ne!(id, TabId(1));
    assert_eq!(w.tab(TabId(1))?.url, Some(url("https://a.example/")?));

    // One private blank tab.
    let mut w = World::new()?;
    let out = w.ui("tab.newPrivate", json!({}))?;
    let private: TabId = serde_json::from_value(out["id"].clone())?;
    let id = open_page(&mut w, "welcome")?;
    assert_ne!(id, private);
    assert!(w.tab(private)?.private && w.tab(private)?.url.is_none());

    // Another page, from a lone blank tab: the blank tab stays (only Welcome takes it).
    let mut w = World::new()?;
    w.restore(&[], None)?;
    let id = open_page(&mut w, "history")?;
    assert_ne!(id, TabId(1));
    assert_eq!(w.ids().len(), 2);
    Ok(())
}

#[test]
fn navigating_into_and_out_of_an_internal_page() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let b = w.open(json!({ "url": "https://b.example/", "background": true }))?;
    w.web_event(WebEvent::Committed {
        tab: a,
        url: url("https://a.example/")?,
    })?;
    assert!(w.tab(a)?.loading);

    // The selected tab goes to a page: its view goes (no picture), and it is Internal.
    w.ui("tab.navigate", json!({ "url": "emblem://downloads" }))?;
    assert_eq!(w.life(a)?, Life::Internal);
    assert_eq!(w.tab(a)?.url, Some(url("emblem://downloads")?));
    assert_eq!(w.tab(a)?.title, "Downloads");
    assert!(!w.tab(a)?.loading);
    assert_eq!(w.web.destroyed, [a]);

    // And back to the web: a new view at the URL.
    let from = w.web.applied.len();
    w.ui("tab.navigate", json!({ "url": "https://c.example/" }))?;
    assert_eq!(w.life(a)?, Life::Active);
    assert_eq!(
        effects_for(&w, a, from),
        [Effect::CreateView {
            tab: a,
            url: Some(url("https://c.example/")?),
            private: false,
            share_store_with: None,
            store: StoreKey::World,
        }]
    );

    // A tab off screen goes to a page too, and comes back from one without a view until it is
    // selected.
    w.ui(
        "tab.navigate",
        json!({ "id": b.0, "url": "emblem://bookmarks" }),
    )?;
    assert_eq!(w.life(b)?, Life::Internal);
    w.ui(
        "tab.navigate",
        json!({ "id": b.0, "url": "https://d.example/" }),
    )?;
    assert_eq!(w.life(b)?, Life::Record);
    // The page's title went with the page: the web page brings its own when it loads.
    assert_eq!(w.tab(b)?.title, "");
    assert_eq!(w.tab(a)?.title, "");
    w.ui("tab.select", json!({ "id": b.0 }))?;
    assert_eq!(w.life(b)?, Life::Active);

    // An `emblem://` URL that is not a page opens nothing.
    for bad in ["emblem://reader", "emblem://history/today"] {
        assert_eq!(
            code(w.ui("tab.navigate", json!({ "url": bad })))?,
            ErrorCode::BadParams,
            "{bad}"
        );
        assert_eq!(
            code(w.ui("tab.new", json!({ "url": bad })))?,
            ErrorCode::BadParams,
            "{bad}"
        );
    }
    // A web page that says it went to one is not believed.
    w.web_event(WebEvent::Committed {
        tab: b,
        url: url("emblem://settings")?,
    })?;
    assert_eq!(w.tab(b)?.url, Some(url("https://d.example/")?));
    assert_eq!(w.life(b)?, Life::Active);
    Ok(())
}

#[test]
fn session_restores_internal_tabs() -> Res<()> {
    let mut w = World::new()?;
    w.restore(
        &[
            ("https://a.example/", false),
            ("emblem://history", false),
            ("emblem://settings", true),
        ],
        Some(1),
    )?;
    // Ids in document order; pins first in the strip: settings, a, history (selected).
    let (a, history, settings) = (TabId(1), TabId(2), TabId(3));
    assert_eq!(w.ids(), [3, 1, 2]);
    assert_eq!(w.selected(), Some(history));
    assert_eq!(w.life(history)?, Life::Internal);
    assert_eq!(w.life(settings)?, Life::Internal);
    assert_eq!(w.life(a)?, Life::Record);
    // R1: the selected tab is a page the window draws, so no view at all.
    assert_eq!(w.web.applied, []);
    // Selecting the web tab makes its one view; the internal tab never gets one.
    w.ui("tab.select", json!({ "id": a.0 }))?;
    assert_eq!(w.web.created, [a]);
    w.ui("tab.select", json!({ "id": settings.0 }))?;
    assert_eq!(w.web.created, [a]);
    Ok(())
}

#[test]
fn probe_shows_internal_tabs_but_page_text_refuses() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let h = open_page(&mut w, "history")?;
    let probe = w.script("window.probe", json!({}))?;
    assert_eq!(probe["selected"], json!(h.0));
    let tabs = probe["tabs"].as_array().ok_or("no tabs")?;
    assert_eq!(tabs.len(), 2);
    assert_eq!(tabs[1]["id"], json!(h.0));
    assert_eq!(tabs[1]["url"], json!("emblem://history"));
    assert_eq!(tabs[1]["life"], json!("internal"));
    assert_eq!(tabs[1]["title"], json!("History"));

    // Its content is the window's: nothing for a script to read or wait for.
    let from = w.web.applied.len();
    assert_unavailable_page_commands(&mut w, h)?;
    assert_eq!(w.web.applied.len(), from);
    // The web tab still answers (later).
    w.pending("page.text", json!({ "id": a.0 }), Call::script())?;
    Ok(())
}

#[test]
fn waits_end_when_a_tab_becomes_an_internal_page() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    assert!(w.tab(a)?.loading);
    let wait = w.pending(
        "tab.wait",
        json!({ "id": a.0, "timeout_ms": 5_000 }),
        Call::script(),
    )?;
    let text = w.pending("page.text", json!({ "id": a.0 }), Call::script())?;

    // The page goes, and with it whatever waited on it: answered now, not at the timeout.
    w.ui("tab.navigate", json!({ "url": "emblem://history" }))?;
    for reply in [wait, text] {
        let answers = w.answers(reply);
        assert_eq!(answers.len(), 1, "{reply:?}");
        assert_eq!(
            answers[0].as_ref().map_err(|e| e.code).err(),
            Some(ErrorCode::Unavailable),
            "{reply:?}"
        );
    }
    Ok(())
}

// ---- site icons (P3 Task 2, R2, R4) -------------------------------------------------------------

fn is_fetch(e: &Effect) -> bool {
    matches!(e, Effect::FetchIcon { .. })
}

/// The `FetchIcon` effects the web side got, as `(key, url, declared)` text.
fn fetches(w: &World) -> Vec<(String, String, Vec<String>)> {
    w.web
        .applied
        .iter()
        .filter_map(|e| match e {
            Effect::FetchIcon { key, url, declared } => Some((
                key.as_str().to_owned(),
                url.as_str().to_owned(),
                declared.iter().map(|d| d.as_str().to_owned()).collect(),
            )),
            _ => None,
        })
        .collect()
}

fn icon_key(page: &str) -> Res<IconKey> {
    Ok(IconKey::of(&url(page)?).ok_or("no icon key")?)
}

fn icon_records(w: &World) -> Vec<String> {
    w.host
        .persisted
        .iter()
        .filter_map(|r| match r {
            Record::Icon { site, .. } => Some(site.as_str().to_owned()),
            _ => None,
        })
        .collect()
}

/// The page of `tab` committed `page` and finished loading, and its collector found `links`.
fn loaded_with_icons(w: &mut World, tab: TabId, page: &str, links: Vec<IconLink>) -> Res<()> {
    w.web_event(WebEvent::Committed {
        tab,
        url: url(page)?,
    })?;
    w.web_event(WebEvent::LoadFinished { tab })?;
    w.web_event(WebEvent::IconLinks {
        tab,
        page: url(page)?,
        links,
    })?;
    Ok(())
}

/// R-2 of the review of part B: an https page whose best icon is on plain http (which the net layer
/// refuses for it) is asked for the https one it has, not for the refused one, and falls back to its
/// own `/favicon.ico` when that is all that is left.
#[test]
fn an_https_page_is_never_asked_for_a_plain_http_icon() -> Res<()> {
    let mut w = World::new()?;
    let tab = w.open(json!({ "url": "https://secure.test/" }))?;
    let declared = vec![
        IconLink::new(url("http://cdn.test/best.png")?, "icon"),
        IconLink::new(url("https://cdn.test/ok.ico")?, "icon"),
    ];
    loaded_with_icons(&mut w, tab, "https://secure.test/", declared)?;
    let asked = fetches(&w);
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert_eq!(asked[0].1, "https://cdn.test/ok.ico");
    assert!(
        asked[0].2.iter().all(|d| d.starts_with("https://")),
        "{asked:?}"
    );

    // Only an http icon declared: the page's own `/favicon.ico`, over https.
    let other = w.open(json!({ "url": "https://other.test/" }))?;
    let declared = vec![IconLink::new(url("http://cdn.test/only.png")?, "icon")];
    loaded_with_icons(&mut w, other, "https://other.test/", declared)?;
    let asked = fetches(&w);
    assert_eq!(asked.len(), 2, "{asked:?}");
    assert_eq!(asked[1].1, "https://other.test/favicon.ico");

    // An http page is asked for the http icon, as before.
    let plain = w.open(json!({ "url": "http://plain.test/" }))?;
    let declared = vec![IconLink::new(url("http://cdn.test/best.png")?, "icon")];
    loaded_with_icons(&mut w, plain, "http://plain.test/", declared)?;
    assert_eq!(fetches(&w)[2].1, "http://cdn.test/best.png");
    Ok(())
}

#[test]
fn private_tab_never_fetches_icons() -> Res<()> {
    let mut w = World::new()?;
    let private = w.open(json!({ "url": "https://secret.test/", "private": true }))?;
    let declared = vec![IconLink::new(url("https://secret.test/i.png")?, "icon")];
    loaded_with_icons(&mut w, private, "https://secret.test/", declared.clone())?;
    assert_eq!(w.count(is_fetch), 0);

    // An icon for that site that comes anyway (another tab asked for it, and has gone) is not
    // kept for the private tab: not on disk, not in memory.
    let png = png_1x1().ok_or("no png")?;
    w.web_event(WebEvent::IconFetched {
        key: icon_key("https://secret.test/")?,
        png: Some(png),
    })?;
    assert!(w.state().icons.is_empty());
    assert!(icon_records(&w).is_empty());

    // A normal tab on the same site does fetch: the page's own link, with the page's declared
    // links and its `/favicon.ico` as what it may fetch (R2).
    let normal = w.open(json!({ "url": "https://secret.test/" }))?;
    loaded_with_icons(&mut w, normal, "https://secret.test/", declared)?;
    assert_eq!(
        fetches(&w),
        [(
            "https://secret.test:443".to_owned(),
            "https://secret.test/i.png".to_owned(),
            vec![
                "https://secret.test/i.png".to_owned(),
                "https://secret.test/favicon.ico".to_owned()
            ]
        )]
    );
    Ok(())
}

#[test]
fn window_probe_reports_icons() -> Res<()> {
    let mut w = World::test_world()?;
    let a = w.script("tab.new", json!({ "url": "https://a.test/" }))?;
    let a: TabId = serde_json::from_value(a["id"].clone())?;
    let b = w.open(json!({ "url": "http://b.test:8080/" }))?;
    let icon_of = |w: &mut World, tab: TabId| -> Res<Value> {
        let probe = w.script("window.probe", json!({}))?;
        let tabs = probe["tabs"].as_array().ok_or("no tabs")?;
        let t = tabs
            .iter()
            .find(|t| t["id"] == json!(tab.0))
            .ok_or("tab not in the probe")?;
        Ok(t["icon"].clone())
    };
    assert_eq!(icon_of(&mut w, a)?, json!(false));
    assert_eq!(icon_of(&mut w, b)?, json!(false));

    // The bench tab's page declares nothing: its `/favicon.ico` is fetched, and it arrives.
    loaded_with_icons(&mut w, a, "https://a.test/", Vec::new())?;
    assert_eq!(
        fetches(&w),
        [(
            "https://a.test:443".to_owned(),
            "https://a.test/favicon.ico".to_owned(),
            vec!["https://a.test/favicon.ico".to_owned()]
        )]
    );
    w.web_event(WebEvent::IconFetched {
        key: icon_key("https://a.test/")?,
        png: png_1x1(),
    })?;
    assert_eq!(icon_of(&mut w, a)?, json!(true));
    assert_eq!(icon_of(&mut w, b)?, json!(false));

    // A fetch that found nothing keeps nothing.
    loaded_with_icons(&mut w, b, "http://b.test:8080/", Vec::new())?;
    w.web_event(WebEvent::IconFetched {
        key: icon_key("http://b.test:8080/")?,
        png: None,
    })?;
    assert_eq!(icon_of(&mut w, b)?, json!(false));
    Ok(())
}

#[test]
fn bench_tab_icon_not_persisted() -> Res<()> {
    let mut w = World::new()?;
    let bench = w.script("tab.new", json!({ "url": "https://bench.test/" }))?;
    let bench: TabId = serde_json::from_value(bench["id"].clone())?;
    assert_eq!(w.tab(bench)?.origin, TabOrigin::Bench);
    loaded_with_icons(&mut w, bench, "https://bench.test/", Vec::new())?;
    assert_eq!(w.count(is_fetch), 1);
    w.web_event(WebEvent::IconFetched {
        key: icon_key("https://bench.test/")?,
        png: png_1x1(),
    })?;
    // In memory for this run (the tab row and the probe show it), never on disk (R4).
    assert!(
        w.state()
            .icons
            .contains_key(&icon_key("https://bench.test/")?)
    );
    assert!(icon_records(&w).is_empty());

    // A known site is not fetched again, from any tab.
    loaded_with_icons(&mut w, bench, "https://bench.test/other", Vec::new())?;
    assert_eq!(w.count(is_fetch), 1);

    // A normal tab's icon is written.
    let normal = w.open(json!({ "url": "https://normal.test/" }))?;
    loaded_with_icons(&mut w, normal, "https://normal.test/", Vec::new())?;
    assert_eq!(w.count(is_fetch), 2);
    w.web_event(WebEvent::IconFetched {
        key: icon_key("https://normal.test/")?,
        png: png_1x1(),
    })?;
    assert_eq!(icon_records(&w), ["https://normal.test:443"]);
    Ok(())
}

#[test]
fn icon_links_of_an_internal_or_unknown_tab_fetch_nothing() -> Res<()> {
    let mut w = World::new()?;
    let h = open_page(&mut w, "history")?;
    let links = vec![IconLink::new(url("https://a.test/i.png")?, "icon")];
    let page = url("https://a.test/")?;
    w.web_event(WebEvent::IconLinks {
        tab: h,
        page: page.clone(),
        links: links.clone(),
    })?;
    w.web_event(WebEvent::IconLinks {
        tab: TabId(99),
        page: page.clone(),
        links,
    })?;
    // A blank tab has no site.
    let blank = w.open(json!({}))?;
    w.web_event(WebEvent::IconLinks {
        tab: blank,
        page,
        links: Vec::new(),
    })?;
    assert_eq!(w.count(is_fetch), 0);
    // An icon nobody's tab is on is dropped.
    w.web_event(WebEvent::IconFetched {
        key: icon_key("https://nobody.test/")?,
        png: png_1x1(),
    })?;
    assert!(w.state().icons.is_empty());
    Ok(())
}

#[test]
fn late_icon_links_after_navigation_dropped() -> Res<()> {
    let mut w = World::new()?;
    let t = w.open(json!({ "url": "https://a.test/" }))?;
    w.web_event(WebEvent::Committed {
        tab: t,
        url: url("https://a.test/")?,
    })?;
    w.web_event(WebEvent::LoadFinished { tab: t })?;
    // The tab moves on to b.test before a.test's report comes.
    w.web_event(WebEvent::Committed {
        tab: t,
        url: url("https://b.test/")?,
    })?;
    w.web_event(WebEvent::IconLinks {
        tab: t,
        page: url("https://a.test/")?,
        links: vec![IconLink::new(url("https://a.test/i.png")?, "icon")],
    })?;
    assert_eq!(w.count(is_fetch), 0, "a.test's links fetched for b.test");
    // An answer for a.test that comes now finds no tab on a.test: kept under no key at all.
    w.web_event(WebEvent::IconFetched {
        key: icon_key("https://a.test/")?,
        png: png_1x1(),
    })?;
    assert!(w.state().icons.is_empty());
    assert!(icon_records(&w).is_empty());
    // b.test's own report fetches for b.test.
    w.web_event(WebEvent::IconLinks {
        tab: t,
        page: url("https://b.test/page")?,
        links: Vec::new(),
    })?;
    assert_eq!(
        fetches(&w),
        [(
            "https://b.test:443".to_owned(),
            "https://b.test/favicon.ico".to_owned(),
            vec!["https://b.test/favicon.ico".to_owned()]
        )]
    );
    Ok(())
}

#[test]
fn bench_icon_persisted_when_normal_tab_visits() -> Res<()> {
    let mut w = World::new()?;
    let bench = w.script("tab.new", json!({ "url": "https://shared.test/" }))?;
    let bench: TabId = serde_json::from_value(bench["id"].clone())?;
    loaded_with_icons(&mut w, bench, "https://shared.test/", Vec::new())?;
    w.web_event(WebEvent::IconFetched {
        key: icon_key("https://shared.test/")?,
        png: png_1x1(),
    })?;
    assert!(icon_records(&w).is_empty());
    assert!(w.state().icons_persisted.is_empty());

    // A normal tab on the site: the icon in memory is written, with no fetch.
    let normal = w.open(json!({ "url": "https://shared.test/x" }))?;
    loaded_with_icons(&mut w, normal, "https://shared.test/x", Vec::new())?;
    assert_eq!(w.count(is_fetch), 1);
    assert_eq!(icon_records(&w), ["https://shared.test:443"]);
    assert!(
        w.state()
            .icons_persisted
            .contains(&icon_key("https://shared.test/")?)
    );
    // Once is enough.
    loaded_with_icons(&mut w, normal, "https://shared.test/y", Vec::new())?;
    assert_eq!(icon_records(&w).len(), 1);

    // An icon that came from the store is on disk already: nothing to write, nothing to fetch.
    let key = icon_key("https://stored.test/")?;
    let mut w = World::with_state(BrowserState {
        icons: [(key.clone(), png_1x1().ok_or("no png")?)].into(),
        icons_persisted: [key].into(),
        ..BrowserState::default()
    })?;
    let t = w.open(json!({ "url": "https://stored.test/" }))?;
    loaded_with_icons(&mut w, t, "https://stored.test/", Vec::new())?;
    assert_eq!(w.count(is_fetch), 0);
    assert!(icon_records(&w).is_empty());
    Ok(())
}

// ---- pages that open tabs, the pop-up ledger, other apps (P3 Task 3, inv #9) -------------------

/// A pending surface the tests make up, far from the ones `FakeWeb` hands out.
fn pending(n: u64) -> emblem_primitives::SurfaceId {
    emblem_primitives::SurfaceId(900 + n)
}

/// A page of `opener` opened `url` in a pending view `surface`.
fn opened(opener: TabId, surface: u64, url: &str, gesture: bool) -> Res<WebEvent> {
    Ok(WebEvent::Opened {
        opener,
        surface: Some(pending(surface)),
        url: Some(SiteUrl::parse(url)?),
        gesture,
        background: false,
    })
}

fn is_reject(e: &Effect) -> bool {
    matches!(e, Effect::RejectView { .. })
}

fn is_adopt(e: &Effect) -> bool {
    matches!(e, Effect::AdoptView { .. })
}

fn external(s: &str) -> Res<emblem_domain::ExternalUrl> {
    Ok(emblem_domain::ExternalUrl::parse(s)?)
}

#[test]
fn blank_target_with_gesture_opens_tab_adopting_view() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let b = w.open(json!({ "url": "https://b.example/", "background": true }))?;
    assert_eq!(w.selected(), Some(a));
    let creates = w.count(is_create);
    w.web_event(opened(a, 1, "https://c.example/x", true)?)?;
    // A new tab right after its opener, selected, holding the view the web engine made.
    let ids = w.ids();
    assert_eq!(ids.len(), 3);
    let new = TabId(ids[1]);
    assert_eq!(ids, [a.0, new.0, b.0]);
    assert_eq!(w.selected(), Some(new));
    let t = w.tab(new)?;
    assert_eq!(t.url, Some(url("https://c.example/x")?));
    assert_eq!(t.surface, Some(pending(1)));
    assert_eq!(t.life, Life::Active);
    assert!(!t.private);
    assert_eq!(w.web.adopted, [(new, pending(1))]);
    assert_eq!(w.count(is_create), creates, "no second view for it");
    // Not a load the engine started: its own `Committed` marks it loading.
    assert!(!w.tab(new)?.loading);
    w.web_event(WebEvent::Committed {
        tab: new,
        url: url("https://c.example/x")?,
    })?;
    assert!(w.tab(new)?.loading);
    Ok(())
}

#[test]
fn popup_without_gesture_rejected_and_listed() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    w.web_event(opened(a, 1, "https://ads.example/1", false)?)?;
    assert_eq!(w.ids(), [a.0], "no tab");
    assert_eq!(
        w.web.rejected,
        [pending(1)],
        "its view is destroyed at once"
    );
    let urls: Vec<Option<SiteUrl>> = w.tab(a)?.blocked.iter().map(|b| b.url.clone()).collect();
    assert_eq!(urls, [Some(url("https://ads.example/1")?)]);
    let probe = w.script("window.probe", json!({}))?;
    assert_eq!(probe["tabs"][0]["blocked"], json!(1), "{probe}");
    // Runtime only: nothing about it is written.
    let written = w.host.persisted.len();
    w.web_event(opened(a, 2, "https://ads.example/2", false)?)?;
    assert_eq!(w.host.persisted.len(), written);
    // **Open** opens it in a new tab after the opener, selected, and takes it off the list. It
    // is named by its id, which stays the same while the list moves.
    let second = w.tab(a)?.blocked[1].id;
    assert_ne!(second, w.tab(a)?.blocked[0].id);
    let out = w.ui("popup.open", json!({ "tab": a.0, "id": second.0 }))?;
    let new: TabId = serde_json::from_value(out["id"].clone())?;
    assert_eq!(w.ids(), [a.0, new.0]);
    assert_eq!(w.selected(), Some(new));
    assert_eq!(w.tab(new)?.url, Some(url("https://ads.example/2")?));
    assert!(w.tab(new)?.life.has_view());
    assert_eq!(w.tab(a)?.blocked.len(), 1);
    assert_eq!(w.tab(new)?.opener, Some(a));
    assert_eq!(
        code(w.ui("popup.open", json!({ "tab": a.0, "id": second.0 })))?,
        ErrorCode::NotFound,
        "taken already"
    );
    // UI only.
    assert_eq!(
        code(w.script("popup.open", json!({ "tab": a.0, "id": 1 })))?,
        ErrorCode::SurfaceDenied
    );
    Ok(())
}

#[test]
fn popup_flood_rejected_and_capped() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://flood.example/" }))?;
    for n in 0..50 {
        w.web_event(opened(a, n, &format!("https://ads.example/{n}"), false)?)?;
    }
    assert_eq!(w.ids(), [a.0], "not one tab opened");
    assert_eq!(w.count(is_reject), 50, "every view destroyed");
    assert_eq!(w.count(is_adopt), 0);
    let blocked = &w.tab(a)?.blocked;
    assert_eq!(blocked.len(), emblem_domain::popups::BLOCKED_CAP);
    assert_eq!(
        blocked.last().and_then(|p| p.url.clone()),
        Some(url("https://ads.example/49")?)
    );
    // The page goes; so does its list.
    w.web_event(WebEvent::Committed {
        tab: a,
        url: url("https://calm.example/")?,
    })?;
    assert!(w.tab(a)?.blocked.is_empty());
    Ok(())
}

#[test]
fn allowed_site_opens_without_gesture() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://www.a.example/page" }))?;
    w.web_event(opened(a, 1, "https://a.example/pop", false)?)?;
    assert_eq!(w.tab(a)?.blocked.len(), 1);
    // **Always allow**: the opener's registrable domain, written with the settings.
    w.ui("popup.allowSite", json!({ "tab": a.0 }))?;
    assert!(w.state().settings.popup_sites.contains("a.example"));
    assert!(matches!(
        w.host.persisted.last(),
        Some(Record::Settings(s)) if s.popup_sites.contains("a.example")
    ));
    w.web_event(opened(a, 2, "https://a.example/pop", false)?)?;
    assert_eq!(w.ids().len(), 2, "opened without a gesture");
    assert_eq!(w.web.adopted.len(), 1);
    // The web engine makes no view for a pop-up without a gesture: the engine makes one, on the
    // opener's store.
    w.web_event(WebEvent::Opened {
        opener: a,
        surface: None,
        url: Some(url("https://a.example/pop2")?),
        gesture: false,
        background: false,
    })?;
    let third = TabId(*w.ids().iter().max().ok_or("no tab")?);
    assert!(w.web.applied.contains(&Effect::CreateView {
        tab: third,
        url: Some(url("https://a.example/pop2")?),
        private: false,
        share_store_with: Some(a),
        store: StoreKey::World,
    }));
    // Another site is still blocked.
    let other = w.open(json!({ "url": "https://b.example/" }))?;
    w.web_event(opened(other, 3, "https://b.example/pop", false)?)?;
    assert_eq!(w.tab(other)?.blocked.len(), 1);
    assert_eq!(
        code(w.script("popup.allowSite", json!({ "tab": a.0 })))?,
        ErrorCode::SurfaceDenied
    );
    Ok(())
}

#[test]
fn opened_from_private_tab_is_private() -> Res<()> {
    let mut w = World::new()?;
    let p = w.open(json!({ "url": "https://secret.example/", "private": true }))?;
    let written = w.host.persisted.len();
    w.web_event(opened(p, 1, "https://secret.example/pop", true)?)?;
    let child = TabId(w.ids()[1]);
    assert!(
        w.tab(child)?.private,
        "a pop-up of a private tab is private"
    );
    assert_eq!(w.web.adopted, [(child, pending(1))]);
    // A ⌘-click: the engine makes the view, on the opener's store.
    w.web_event(WebEvent::Opened {
        opener: p,
        surface: None,
        url: Some(url("https://secret.example/link")?),
        gesture: true,
        background: true,
    })?;
    let clicked = TabId(*w.ids().iter().max().ok_or("no tab")?);
    assert!(w.tab(clicked)?.private);
    assert!(w.web.applied.contains(&Effect::CreateView {
        tab: clicked,
        url: Some(url("https://secret.example/link")?),
        private: true,
        share_store_with: Some(p),
        store: StoreKey::World,
    }));
    // A blocked list on a private tab, and Always allow refused there (R4): nothing written.
    w.web_event(opened(p, 2, "https://ads.example/", false)?)?;
    assert_eq!(w.tab(p)?.blocked.len(), 1);
    assert_eq!(
        code(w.ui("popup.allowSite", json!({ "tab": p.0 })))?,
        ErrorCode::Unavailable
    );
    assert!(w.state().settings.popup_sites.is_empty());
    assert_eq!(
        w.host.persisted.len(),
        written,
        "nothing private reaches the disk"
    );
    Ok(())
}

#[test]
fn opened_from_private_tab_is_hidden_from_a_script() -> Res<()> {
    let mut w = World::new()?;
    let p = w.open(json!({ "url": "https://secret.example/", "private": true }))?;
    w.web_event(opened(p, 1, "https://secret.example/pop", true)?)?;
    let probe = w.script("window.probe", json!({}))?;
    assert_eq!(probe["tabs"], json!([]), "{probe}");
    Ok(())
}

#[test]
fn mailto_with_gesture_opens_external() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let ext = |u: &str, gesture: bool| -> Res<WebEvent> {
        Ok(WebEvent::ExternalScheme {
            tab: a,
            url: external(u)?,
            gesture,
        })
    };
    w.web_event(ext("mailto:someone@example.com", true)?)?;
    assert_eq!(
        w.web.externals,
        [(external("mailto:someone@example.com")?, false)],
        "opens without asking: not a confirmed one"
    );
    w.web_event(ext("tel:+15551234", true)?)?;
    assert_eq!(w.web.externals.len(), 2);
    // Without a gesture nothing opens; another app's scheme asks first
    // (`unknown_scheme_needs_confirmation`).
    w.web_event(ext("mailto:spam@example.com", false)?)?;
    w.web_event(ext("zoommtg://zoom.us/join", true)?)?;
    assert_eq!(w.web.externals.len(), 2);
    // A tab that is not there opens nothing.
    w.web_event(WebEvent::ExternalScheme {
        tab: TabId(99),
        url: external("mailto:a@b.c")?,
        gesture: true,
    })?;
    assert_eq!(w.web.externals.len(), 2);
    Ok(())
}

#[test]
fn pending_view_rejected_when_opener_closes() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let b = w.open(json!({ "url": "https://b.example/" }))?;
    // The window opened, then its opener closed before the engine heard of it.
    w.ui("tab.close", json!({ "id": a.0 }))?;
    w.web_event(opened(a, 1, "https://c.example/", true)?)?;
    assert_eq!(w.ids(), [b.0], "no tab for it");
    assert_eq!(w.web.rejected, [pending(1)]);
    // An opener that shows an internal page now has no page: rejected too.
    w.ui(
        "tab.navigate",
        json!({ "id": b.0, "url": "emblem://settings" }),
    )?;
    w.web_event(opened(b, 2, "https://c.example/", true)?)?;
    assert_eq!(w.web.rejected, [pending(1), pending(2)]);
    assert_eq!(w.ids(), [b.0]);
    // A ⌘-click from a tab that is gone opens nothing.
    w.web_event(WebEvent::Opened {
        opener: a,
        surface: None,
        url: Some(url("https://c.example/")?),
        gesture: true,
        background: true,
    })?;
    assert_eq!(w.ids(), [b.0]);
    Ok(())
}

#[test]
fn adopting_a_view_that_went_loads_a_fresh_one() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    // The opener crashed and the web engine dropped the pending view before the engine got to
    // it: the adopt fails and the new tab loads its URL in a view of its own.
    w.web.refuse = Some(|e| matches!(e, Effect::AdoptView { .. }));
    w.web.open_pending(pending(1));
    w.web.pending.clear();
    let out = w.engine.on_web_event(
        opened(a, 1, "https://c.example/", true)?,
        &mut w.web,
        &mut w.host,
    );
    w.views_agree()?;
    out?;
    let new = TabId(w.ids()[1]);
    assert!(w.tab(new)?.life.has_view());
    assert!(w.web.created.contains(&new));
    // On its opener's store.
    assert!(w.web.applied.contains(&Effect::CreateView {
        tab: new,
        url: Some(url("https://c.example/")?),
        private: false,
        share_store_with: Some(a),
        store: StoreKey::World,
    }));
    Ok(())
}

#[test]
fn cmd_click_opens_background_tab() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let b = w.open(json!({ "url": "https://b.example/", "background": true }))?;
    let click = |background: bool| -> Res<WebEvent> {
        Ok(WebEvent::Opened {
            opener: a,
            surface: None,
            url: Some(url("https://a.example/linked")?),
            gesture: true,
            background,
        })
    };
    w.web_event(click(true)?)?;
    let ids = w.ids();
    let new = TabId(ids[1]);
    assert_eq!(ids, [a.0, new.0, b.0], "right after its opener");
    assert_eq!(w.selected(), Some(a), "⌘-click: the background");
    assert_eq!(w.life(new)?, Life::Background, "with its view at once (R1)");
    assert!(w.web.applied.contains(&Effect::CreateView {
        tab: new,
        url: Some(url("https://a.example/linked")?),
        private: false,
        share_store_with: Some(a),
        store: StoreKey::World,
    }));
    // ⇧⌘-click: in front.
    w.web_event(click(false)?)?;
    let front = TabId(*w.ids().iter().max().ok_or("no tab")?);
    assert_eq!(w.selected(), Some(front));
    assert_eq!(w.life(front)?, Life::Active);
    // A pop-up of a tab that is not selected never takes the selection.
    w.web_event(opened(b, 1, "https://b.example/pop", true)?)?;
    assert_eq!(w.selected(), Some(front));
    Ok(())
}

#[test]
fn gesture_for_test_is_test_world_only() -> Res<()> {
    let mut real = World::new()?;
    let a = real.open(json!({ "url": "https://a.example/" }))?;
    assert_eq!(
        code(real.script("tab.gestureForTest", json!({ "id": a.0 })))?,
        ErrorCode::Unavailable
    );
    assert!(real.web.gestures.is_empty());
    let mut test = World::test_world()?;
    let a = test.open(json!({ "url": "https://a.example/" }))?;
    test.script("tab.gestureForTest", json!({ "id": a.0 }))?;
    assert_eq!(test.web.gestures, [a]);
    assert_eq!(
        code(test.ui("tab.gestureForTest", json!({ "id": a.0 })))?,
        ErrorCode::SurfaceDenied
    );
    assert_eq!(
        code(test.script("tab.gestureForTest", json!({ "id": 99 })))?,
        ErrorCode::NotFound
    );
    Ok(())
}

#[test]
fn bookmark_add_for_test_is_test_world_only() -> Res<()> {
    // A real world: refused, nothing kept; `bookmark.add` stays the window's.
    let mut real = World::new()?;
    let a = page_tab(&mut real, "https://rust-lang.org/", "Rust")?;
    let written = real.host.persisted.len();
    assert_eq!(
        code(real.script("bookmark.addForTest", json!({ "tab": a.0 })))?,
        ErrorCode::Unavailable
    );
    assert_eq!(
        code(real.script("bookmark.add", json!({ "tab": a.0 })))?,
        ErrorCode::SurfaceDenied
    );
    assert!(links_in(&real, ROOT).is_empty());
    assert_eq!(real.host.persisted.len(), written);

    // A test world: the window's own code, so the same bookmark.
    let mut test = World::test_world()?;
    let b = page_tab(&mut test, "https://rust-lang.org/", "Rust")?;
    let out = test.script("bookmark.addForTest", json!({ "tab": b.0 }))?;
    assert_eq!(out["created"], json!(true));
    assert_eq!(
        links_in(&test, ROOT),
        [("Rust".to_owned(), "https://rust-lang.org/".to_owned())]
    );
    assert_eq!(bookmark_records(&test).len(), 1);
    let again = test.ui("bookmark.add", json!({ "tab": b.0 }))?;
    assert_eq!(again["created"], json!(false));
    assert_eq!(again["id"], out["id"]);
    // Only the script surface has it, and it keeps the window's rules: a bench tab, which is what
    // a script's `tab.new` makes, is never bookmarked (R4), and a missing tab is not found.
    assert_eq!(
        code(test.ui("bookmark.addForTest", json!({})))?,
        ErrorCode::SurfaceDenied
    );
    let made = test.script("tab.new", json!({ "url": "https://bench.example/" }))?;
    let bench: TabId = serde_json::from_value(made["id"].clone())?;
    assert_eq!(
        code(test.script("bookmark.addForTest", json!({ "tab": bench.0 })))?,
        ErrorCode::Unavailable
    );
    assert_eq!(
        code(test.script("bookmark.addForTest", json!({ "tab": 99 })))?,
        ErrorCode::NotFound
    );
    assert_eq!(bookmark_records(&test).len(), 1);
    Ok(())
}

#[test]
fn history_clear_for_test_is_test_world_only() -> Res<()> {
    // A real world: refused, the history stays; `history.clear` stays the window's.
    let mut real = World::new()?;
    let a = real.open(json!({ "url": "https://a.example/" }))?;
    visit_at(&mut real, a, 1_000, "https://a.example/", "A")?;
    assert_eq!(
        code(real.script("history.clearForTest", json!({ "range": "all" })))?,
        ErrorCode::Unavailable
    );
    assert_eq!(
        code(real.script("history.clear", json!({ "range": "all" })))?,
        ErrorCode::SurfaceDenied
    );
    assert_eq!(real.state().history.len(), 1);

    // A test world: the window's own code, the same event and the same store record.
    let mut test = World::test_world()?;
    let b = test.open(json!({ "url": "https://a.example/" }))?;
    visit_at(&mut test, b, 1_000, "https://a.example/", "A")?;
    assert_eq!(test.state().history.len(), 1);
    test.clock.set(2_000);
    let out = test.script("history.clearForTest", json!({ "range": "all" }))?;
    assert_eq!(out["removed"], json!(1));
    assert!(test.state().history.is_empty());
    assert_eq!(test.state().cleared_at, Millis(2_000));
    assert!(history_records(&test).iter().any(|r| r == "cleared 0"));
    assert_eq!(
        code(test.script("history.clearForTest", json!({ "range": "week" })))?,
        ErrorCode::BadParams
    );
    assert_eq!(
        code(test.ui("history.clearForTest", json!({ "range": "all" })))?,
        ErrorCode::SurfaceDenied
    );
    assert_eq!(
        code(test.script("history.clear", json!({ "range": "all" })))?,
        ErrorCode::SurfaceDenied
    );
    Ok(())
}

#[test]
fn settings_set_for_test_is_test_world_only() -> Res<()> {
    let change = json!({ "key": "search_engine", "value": "kagi" });
    // A real world: a script cannot change a setting, by either name.
    let mut real = World::new()?;
    real.open(json!({ "url": "https://a.example/" }))?;
    let before = real.state().settings.clone();
    let written = real.host.persisted.len();
    assert_eq!(
        code(real.script("settings.setForTest", change.clone()))?,
        ErrorCode::Unavailable
    );
    assert_eq!(
        code(real.script("settings.set", change.clone()))?,
        ErrorCode::SurfaceDenied
    );
    assert_eq!(real.state().settings, before);
    assert_eq!(real.host.persisted.len(), written);

    // A test world: the window's own code, with its checks and its record.
    let mut test = World::test_world()?;
    test.open(json!({ "url": "https://a.example/" }))?;
    assert_eq!(
        test.state().settings.search_engine,
        SearchEngine::DuckDuckGo
    );
    test.script("settings.setForTest", change.clone())?;
    assert_eq!(test.state().settings.search_engine, SearchEngine::Kagi);
    let records = settings_records(&test);
    assert_eq!(records.len(), 1);
    assert_eq!(*records[0], test.state().settings);
    // The window's refusals hold: a value that is not the picker's, an unknown key, an unsafe
    // sleep time.
    for (key, value) in [
        ("search_engine", json!("yandex")),
        ("no_such_setting", json!(true)),
        ("sleep_after_ms", json!(30_000)),
    ] {
        assert_eq!(
            code(test.script("settings.setForTest", json!({ "key": key, "value": value })))?,
            ErrorCode::BadParams,
            "{key}"
        );
    }
    // And it is the script's only: the window uses `settings.set`, which a script still cannot.
    assert_eq!(
        code(test.ui("settings.setForTest", change.clone()))?,
        ErrorCode::SurfaceDenied
    );
    assert_eq!(
        code(test.script("settings.set", change))?,
        ErrorCode::SurfaceDenied
    );
    assert_eq!(settings_records(&test).len(), 1);
    Ok(())
}

/// Every command whose id ends in `ForTest` is refused in a real world by its own `available`, so
/// a future one written without `test_world_only` fails here, not in someone's real profile.
#[test]
fn every_for_test_command_is_refused_in_a_real_world() -> Res<()> {
    let registry = Registry::build(cmds::all())?;
    let real = BrowserState::default();
    assert!(!real.world_is_test);
    let test = BrowserState {
        world_is_test: true,
        kill_for_test: true,
        ..BrowserState::default()
    };
    let mut seen = Vec::new();
    for spec in registry.iter().filter(|s| s.id().ends_with("ForTest")) {
        let id = spec.id();
        assert!(
            spec.is_available(&real).is_err(),
            "{id} is available in a real world"
        );
        assert!(
            spec.is_available(&test).is_ok(),
            "{id} is not available in a test world"
        );
        seen.push(id);
    }
    // Not vacuous: the nine there are today.
    assert!(seen.len() >= 9, "{seen:?}");
    for id in [
        "bookmark.addForTest",
        "history.clearForTest",
        "settings.setForTest",
    ] {
        assert!(seen.contains(&id), "{id} not among {seen:?}");
    }
    // None is on the window's surface.
    for spec in registry.iter().filter(|s| s.id().ends_with("ForTest")) {
        assert!(
            !spec.surfaces().contains(Surface::Ui),
            "{} is on the window's surface",
            spec.id()
        );
    }
    Ok(())
}

#[test]
fn page_opened_tab_closes_itself() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    w.web_event(opened(a, 1, "https://login.example/oauth", true)?)?;
    let pop = TabId(w.ids()[1]);
    assert_eq!(w.selected(), Some(pop));
    assert_eq!(w.tab(pop)?.opener, Some(a));
    // `window.close()` in the pop-up: its tab closes, its view goes, its opener is selected.
    w.web_event(WebEvent::CloseRequested { tab: pop })?;
    assert_eq!(w.ids(), [a.0]);
    assert_eq!(w.selected(), Some(a));
    assert!(w.web.destroyed.contains(&pop));
    // A pending view its page closed before the engine got to it: no tab is left, and no fresh
    // view is made for it (the fallback is for a view that went with its opener).
    let creates = w.count(is_create);
    w.web.open_pending(pending(2));
    w.web.close_pending_by_page(pending(2));
    let out = w.engine.on_web_event(
        opened(a, 2, "https://login.example/again", true)?,
        &mut w.web,
        &mut w.host,
    );
    w.views_agree()?;
    out?;
    assert_eq!(w.ids(), [a.0], "the tab it would have had is gone");
    assert_eq!(w.selected(), Some(a));
    assert_eq!(w.count(is_create), creates);
    assert!(w.engine.last_effect_errors().is_empty(), "not a failure");
    Ok(())
}

#[test]
fn user_tab_ignores_close_request() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let b = w.open(json!({ "url": "https://b.example/" }))?;
    w.web_event(WebEvent::CloseRequested { tab: b })?;
    w.web_event(WebEvent::CloseRequested { tab: a })?;
    assert_eq!(w.ids(), [a.0, b.0], "a tab the person opened stays");
    // So does a reopened one, even if a page had opened it.
    w.web_event(opened(a, 1, "https://c.example/", true)?)?;
    let pop = TabId(w.ids()[1]);
    w.ui("tab.close", json!({ "id": pop.0 }))?;
    w.ui("tab.reopen", json!({}))?;
    assert_eq!(w.tab(pop)?.opener, None);
    w.web_event(WebEvent::CloseRequested { tab: pop })?;
    assert!(w.tab(pop).is_ok());
    // A tab that is not there: nothing.
    w.web_event(WebEvent::CloseRequested { tab: TabId(99) })?;
    Ok(())
}

#[test]
fn bench_tab_cannot_allow_site() -> Res<()> {
    let mut w = World::new()?;
    let out = w.script("tab.new", json!({ "url": "https://bench.example/" }))?;
    let bench: TabId = serde_json::from_value(out["id"].clone())?;
    assert_eq!(w.tab(bench)?.origin, TabOrigin::Bench);
    let written = w.host.persisted.len();
    assert_eq!(
        code(w.ui("popup.allowSite", json!({ "tab": bench.0 })))?,
        ErrorCode::Unavailable
    );
    assert!(w.state().settings.popup_sites.is_empty());
    assert_eq!(
        w.host.persisted.len(),
        written,
        "a bench tab writes nothing (R4)"
    );
    Ok(())
}

// ---- dialogs held per tab, sign-ins, certificate warnings (P3 Task 4) --------------------------

fn alert_on(tab: TabId, id: u64, message: &str) -> Res<WebEvent> {
    Ok(WebEvent::Dialog {
        tab,
        id: DialogId(id),
        kind: DialogKind::Alert {
            message: message.to_owned(),
        },
        origin: url("https://a.example/")?,
    })
}

fn cert_error_on(tab: TabId, id: u64, origin: &str) -> Res<WebEvent> {
    Ok(WebEvent::Dialog {
        tab,
        id: DialogId(id),
        kind: DialogKind::CertError {
            summary: "The certificate is not trusted.".to_owned(),
        },
        origin: url(origin)?,
    })
}

/// The kinds `window.probe` lists for each tab, in strip order.
fn probe_dialogs(w: &mut World) -> Res<Vec<Value>> {
    let probe = w.script("window.probe", json!({}))?;
    Ok(probe["tabs"]
        .as_array()
        .ok_or("no tabs")?
        .iter()
        .map(|t| t["dialogs"].clone())
        .collect())
}

fn answers_to(w: &World, id: u64) -> Vec<&DialogAnswer> {
    w.web
        .dialog_answers
        .iter()
        .filter(|(d, _)| *d == DialogId(id))
        .map(|(_, a)| a)
        .collect()
}

#[test]
fn background_dialog_held_until_selected() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let b = w.open(json!({ "url": "https://b.example/", "background": true }))?;
    assert_eq!(w.selected(), Some(a));
    // B's page calls alert while the person looks at A: it waits on B, and A shows nothing.
    w.web_event(alert_on(b, 1, "from b")?)?;
    assert_eq!(w.tab(b)?.dialogs.len(), 1);
    assert!(
        w.state().shown_dialog().is_none(),
        "never over another tab's page"
    );
    assert!(w.web.dialog_answers.is_empty(), "held, not answered");
    assert_eq!(probe_dialogs(&mut w)?, [json!([]), json!(["alert"])]);
    // B is held awake while its page waits (a sleep would answer it unseen).
    w.clock.set(SLEEP_AFTER * 2);
    w.internal("tabs.tick", json!({}))?;
    assert_eq!(w.life(b)?, Life::Background);
    // Selecting B shows its first dialog.
    w.ui("tab.select", json!({ "id": b.0 }))?;
    let shown = w.state().shown_dialog().ok_or("nothing shown")?;
    assert_eq!(shown.id, DialogId(1));
    // A's own dialog now waits on A.
    w.web_event(alert_on(a, 2, "from a")?)?;
    assert_eq!(w.state().shown_dialog().map(|d| d.id), Some(DialogId(1)));
    // The person answers what is shown: the page gets it, once, and the queue moves on.
    w.ui("dialog.answer", json!({ "id": 1, "answer": "accept" }))?;
    assert_eq!(answers_to(&w, 1), [&DialogAnswer::Accept]);
    assert!(w.tab(b)?.dialogs.is_empty());
    assert!(w.state().shown_dialog().is_none());
    w.ui("tab.select", json!({ "id": a.0 }))?;
    assert_eq!(w.state().shown_dialog().map(|d| d.id), Some(DialogId(2)));
    // A dialog that is not waiting any more.
    assert_eq!(
        code(w.ui("dialog.answer", json!({ "id": 1, "answer": "accept" })))?,
        ErrorCode::NotFound
    );
    // Nothing about dialogs reaches the disk.
    assert!(!format!("{:?}", w.host.persisted).contains("from"));
    Ok(())
}

#[test]
fn dialog_answered_once_on_close() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let b = w.open(json!({ "url": "https://b.example/", "background": true }))?;
    w.web_event(alert_on(b, 1, "one")?)?;
    w.web_event(WebEvent::Dialog {
        tab: b,
        id: DialogId(2),
        kind: DialogKind::Confirm {
            message: "two".to_owned(),
        },
        origin: url("https://b.example/")?,
    })?;
    // Closing B answers both with a cancel, each exactly once (the harness fails on a second).
    w.ui("tab.close", json!({ "id": b.0 }))?;
    assert_eq!(answers_to(&w, 1), [&DialogAnswer::Cancel]);
    assert_eq!(answers_to(&w, 2), [&DialogAnswer::Cancel]);
    assert!(w.web.dialogs_open.is_empty());
    // The person navigates A away from a waiting dialog: cancelled, even if the load never
    // commits; the commit that follows changes nothing.
    w.web_event(alert_on(a, 3, "three")?)?;
    w.ui(
        "tab.navigate",
        json!({ "id": a.0, "url": "https://elsewhere.example/" }),
    )?;
    assert_eq!(answers_to(&w, 3), [&DialogAnswer::Cancel]);
    assert!(w.tab(a)?.dialogs.is_empty());
    // A page that navigates itself: the web engine answered at the commit, and the queue goes.
    w.web_event(alert_on(a, 4, "four")?)?;
    w.web_event(WebEvent::Committed {
        tab: a,
        url: url("https://next.example/")?,
    })?;
    assert_eq!(answers_to(&w, 4), [&DialogAnswer::Cancel]);
    assert!(w.tab(a)?.dialogs.is_empty());
    // A reload, and a crash of the page on screen (its one automatic reload keeps the view).
    w.web_event(alert_on(a, 5, "five")?)?;
    w.ui("tab.reload", json!({ "id": a.0 }))?;
    assert_eq!(answers_to(&w, 5), [&DialogAnswer::Cancel]);
    w.web_event(alert_on(a, 6, "six")?)?;
    w.crash(a)?;
    assert_eq!(answers_to(&w, 6), [&DialogAnswer::Cancel]);
    assert!(w.tab(a)?.dialogs.is_empty());
    // A dialog for a tab that is gone, or that shows an internal page, is answered at once.
    w.web_event(alert_on(b, 7, "late")?)?;
    assert_eq!(answers_to(&w, 7), [&DialogAnswer::Cancel]);
    w.ui(
        "tab.navigate",
        json!({ "id": a.0, "url": "emblem://settings" }),
    )?;
    w.web_event(alert_on(a, 8, "late")?)?;
    assert_eq!(answers_to(&w, 8), [&DialogAnswer::Cancel]);
    assert!(w.tab(a)?.dialogs.is_empty());
    Ok(())
}

#[test]
fn dialog_queue_capped() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let b = w.open(json!({ "url": "https://loop.example/", "background": true }))?;
    // A page that calls alert in a loop (from frames that each wait on their own).
    for n in 1..=50 {
        w.web_event(alert_on(b, n, "again")?)?;
    }
    let cap = emblem_domain::dialogs::DIALOG_CAP;
    assert_eq!(w.tab(b)?.dialogs.len(), cap);
    // The first five wait; every other one was cancelled at once.
    let waiting: Vec<u64> = w.tab(b)?.dialogs.iter().map(|d| d.id.0).collect();
    assert_eq!(waiting, [1, 2, 3, 4, 5]);
    assert_eq!(w.web.dialog_answers.len(), 45);
    assert!(
        w.web
            .dialog_answers
            .iter()
            .all(|(id, a)| id.0 > 5 && *a == DialogAnswer::Cancel)
    );
    assert_eq!(w.web.dialogs_open.len(), cap);
    // The person's tab is untouched.
    assert!(w.tab(a)?.dialogs.is_empty());
    Ok(())
}

#[test]
fn localhost_cert_error_excused() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://localhost:8443/" }))?;
    for (n, origin) in [
        "https://localhost:8443/",
        "https://127.0.0.1:8443/",
        "https://127.3.4.5/",
        "https://[::1]:8443/",
    ]
    .iter()
    .enumerate()
    {
        let id = u64::try_from(n)? + 1;
        w.web_event(cert_error_on(a, id, origin)?)?;
        assert_eq!(answers_to(&w, id), [&DialogAnswer::Accept], "{origin}");
    }
    assert!(w.tab(a)?.dialogs.is_empty(), "nothing asked");
    assert!(w.state().cert_bypass.is_empty(), "nothing remembered");
    // Anything else asks.
    for (id, origin) in [
        (10, "https://127.0.0.1.nip.io/"),
        (11, "https://sub.localhost/"),
        (12, "https://10.0.0.1/"),
    ] {
        w.web_event(cert_error_on(a, id, origin)?)?;
        assert!(answers_to(&w, id).is_empty(), "{origin}");
    }
    assert_eq!(w.tab(a)?.dialogs.len(), 3);
    Ok(())
}

#[test]
fn cert_bypass_not_persisted() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://www.bad.example/" }))?;
    let b = w.open(json!({ "url": "https://img.bad.example/", "background": true }))?;
    w.web_event(cert_error_on(a, 1, "https://www.bad.example/")?)?;
    w.web_event(cert_error_on(b, 2, "https://img.bad.example/")?)?;
    w.web_event(cert_error_on(b, 3, "https://other.example/")?)?;
    // **Go back** on another site's warning: rejected, nothing let through.
    w.ui("tab.select", json!({ "id": b.0 }))?;
    w.ui("dialog.answer", json!({ "id": 3, "answer": "cancel" }))?;
    assert_eq!(answers_to(&w, 3), [&DialogAnswer::Cancel]);
    assert!(w.state().cert_bypass.is_empty());
    // **Visit anyway (this site)**: the registrable domain is let through for this run, and the
    // other warning of that site that waits is accepted with it.
    w.ui("tab.select", json!({ "id": a.0 }))?;
    let written = w.host.persisted.len();
    w.ui("dialog.answer", json!({ "id": 1, "answer": "accept" }))?;
    assert_eq!(answers_to(&w, 1), [&DialogAnswer::Accept]);
    assert_eq!(answers_to(&w, 2), [&DialogAnswer::Accept]);
    assert!(w.tab(b)?.dialogs.is_empty());
    assert!(
        w.state()
            .cert_bypass
            .contains(&(false, "bad.example".to_owned()))
    );
    // A later warning of that site is let through without asking.
    w.web_event(cert_error_on(a, 4, "https://cdn.bad.example/")?)?;
    assert_eq!(answers_to(&w, 4), [&DialogAnswer::Accept]);
    assert!(w.tab(a)?.dialogs.is_empty());
    // Never written: no record at all came of it (the settings and the session are untouched).
    assert_eq!(w.host.persisted.len(), written, "{:?}", w.host.persisted);
    assert!(
        !w.host
            .persisted
            .iter()
            .any(|r| matches!(r, Record::Settings(_))),
        "the settings were never written"
    );
    assert!(
        !w.state()
            .settings
            .shield_paused_hosts
            .contains("bad.example")
    );
    let settings = serde_json::to_string(&w.state().settings)?;
    assert!(!settings.contains("bad.example"), "{settings}");
    // Accept is not an answer to a sign-in, and an answer must fit its dialog.
    w.web_event(WebEvent::Dialog {
        tab: a,
        id: DialogId(5),
        kind: DialogKind::BasicAuth {
            realm: "r".to_owned(),
            host: "www.bad.example".to_owned(),
        },
        origin: url("https://www.bad.example/")?,
    })?;
    assert_eq!(
        code(w.ui("dialog.answer", json!({ "id": 5, "answer": "accept" })))?,
        ErrorCode::BadParams
    );
    assert_eq!(w.tab(a)?.dialogs.len(), 1, "still waiting");
    Ok(())
}

#[test]
fn script_cannot_answer_dialogs_on_real_world() -> Res<()> {
    let mut real = World::new()?;
    let a = real.open(json!({ "url": "https://a.example/" }))?;
    real.web_event(alert_on(a, 1, "hi")?)?;
    // A script sees that something waits, not what it says, and cannot answer it.
    assert_eq!(probe_dialogs(&mut real)?, [json!(["alert"])]);
    let probe = real.script("window.probe", json!({}))?;
    assert!(!probe.to_string().contains("hi\""), "{probe}");
    assert_eq!(
        code(real.script("dialog.answer", json!({ "id": 1, "answer": "accept" })))?,
        ErrorCode::SurfaceDenied
    );
    assert_eq!(
        code(real.script(
            "dialog.answerForTest",
            json!({ "id": 1, "answer": "accept" })
        ))?,
        ErrorCode::Unavailable
    );
    assert_eq!(real.tab(a)?.dialogs.len(), 1);
    assert!(real.web.dialog_answers.is_empty());
    // A test world's script may, and only there; the window never through the test command.
    let mut test = World::test_world()?;
    let a = test.open(json!({ "url": "https://a.example/" }))?;
    test.web_event(WebEvent::Dialog {
        tab: a,
        id: DialogId(1),
        kind: DialogKind::Prompt {
            message: "name?".to_owned(),
            default: "x".to_owned(),
        },
        origin: url("https://a.example/")?,
    })?;
    assert_eq!(
        code(test.ui(
            "dialog.answerForTest",
            json!({ "id": 1, "answer": { "text": "Ann" } })
        ))?,
        ErrorCode::SurfaceDenied
    );
    test.script(
        "dialog.answerForTest",
        json!({ "id": 1, "answer": { "text": "Ann" } }),
    )?;
    assert_eq!(
        answers_to(&test, 1),
        [&DialogAnswer::Text("Ann".to_owned())]
    );
    Ok(())
}

#[test]
fn unknown_scheme_needs_confirmation() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://meet.example/" }))?;
    let ext = |u: &str, gesture: bool| -> Res<WebEvent> {
        Ok(WebEvent::ExternalScheme {
            tab: a,
            url: external(u)?,
            gesture,
        })
    };
    // Without a gesture: dropped, nothing asks.
    w.web_event(ext("zoommtg://zoom.us/join?confno=1", false)?)?;
    assert!(w.tab(a)?.dialogs.is_empty());
    // With one: "Open <app> to handle this link?" waits on the tab, and nothing opens yet.
    w.web_event(ext("zoommtg://zoom.us/join?confno=2", true)?)?;
    assert!(w.web.externals.is_empty());
    let dialog = w.tab(a)?.dialogs.first().cloned().ok_or("no dialog")?;
    assert_eq!(
        dialog.kind,
        DialogKind::External {
            url: external("zoommtg://zoom.us/join?confno=2")?
        }
    );
    assert!(dialog.id.0 >= DialogId::ENGINE_FIRST, "the engine's own id");
    assert_eq!(probe_dialogs(&mut w)?, [json!(["external"])]);
    // **Open**: the link goes to its app, confirmed. No page waited on it.
    w.ui(
        "dialog.answer",
        json!({ "id": dialog.id.0, "answer": "accept" }),
    )?;
    assert_eq!(
        w.web.externals,
        [(external("zoommtg://zoom.us/join?confno=2")?, true)]
    );
    assert!(w.web.dialog_answers.is_empty() && w.web.stale_answers.is_empty());
    // Cancel opens nothing.
    w.web_event(ext("slack://open", true)?)?;
    let id = w
        .tab(a)?
        .dialogs
        .first()
        .map(|d| d.id.0)
        .ok_or("no dialog")?;
    w.ui("dialog.answer", json!({ "id": id, "answer": "cancel" }))?;
    assert_eq!(w.web.externals.len(), 1);
    assert!(w.tab(a)?.dialogs.is_empty());
    // mailto: still opens without asking, not as a confirmed one.
    w.web_event(ext("mailto:a@b.example", true)?)?;
    assert_eq!(w.web.externals.len(), 2);
    assert!(w.tab(a)?.dialogs.is_empty());
    assert_eq!(
        w.web.externals.last(),
        Some(&(external("mailto:a@b.example")?, false))
    );
    Ok(())
}

#[test]
fn basic_auth_password_never_logged() -> Res<()> {
    const PASSWORD: &str = "correct-horse-battery-staple";
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://intranet.example/" }))?;
    w.web_event(WebEvent::Dialog {
        tab: a,
        id: DialogId(1),
        kind: DialogKind::BasicAuth {
            realm: "Staff".to_owned(),
            host: "intranet.example".to_owned(),
        },
        origin: url("https://intranet.example/")?,
    })?;
    // An answer that does not fit (a password for an alert) is refused without repeating it.
    w.web_event(alert_on(a, 2, "hi")?)?;
    let refused = w.ui(
        "dialog.answer",
        json!({ "id": 2, "answer": { "credentials": { "user": "ann", "password": PASSWORD } } }),
    );
    let refused = refused.err().ok_or("accepted a password for an alert")?;
    assert_eq!(refused.code, ErrorCode::BadParams);
    assert!(!format!("{refused:?} {refused}").contains(PASSWORD));
    w.ui(
        "dialog.answer",
        json!({ "id": 1, "answer": { "credentials": { "user": "ann", "password": PASSWORD } } }),
    )?;
    // The web engine got it, to build its credential...
    let got = answers_to(&w, 1);
    let Some(DialogAnswer::Credentials { user, password }) = got.first() else {
        return Err(format!("{got:?}").into());
    };
    assert_eq!((user.as_str(), password.expose()), ("ann", PASSWORD));
    // ...and it is nowhere else: not in what any Debug shows, the state, the store's records or
    // the engine's errors.
    let shown = format!(
        "{:?} {:?} {:?} {:?} {:?}",
        w.web.applied,
        w.web.dialog_answers,
        w.state(),
        w.host.persisted,
        w.engine.last_effect_errors()
    );
    assert!(!shown.contains(PASSWORD), "the password was shown");
    assert!(shown.contains("<redacted>"));
    Ok(())
}

#[test]
fn closing_popup_tab_returns_to_opener() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://app.example/" }))?;
    let b = w.open(json!({ "url": "https://b.example/" }))?;
    w.ui("tab.select", json!({ "id": a.0 }))?;
    // The sign-in pop-up opens right after A, and the person moves the tab to the end.
    w.web_event(opened(a, 1, "https://login.example/oauth", true)?)?;
    let pop = TabId(w.ids()[1]);
    assert_eq!(w.selected(), Some(pop));
    w.ui("tab.move", json!({ "id": pop.0, "to": 2 }))?;
    assert_eq!(w.ids(), [a.0, b.0, pop.0]);
    // Its page closes it: back to A, not to the strip neighbour B.
    w.web_event(WebEvent::CloseRequested { tab: pop })?;
    assert_eq!(w.selected(), Some(a));
    // The person closes one: the same.
    w.web_event(opened(a, 2, "https://login.example/again", true)?)?;
    let pop2 = TabId(*w.ids().iter().max().ok_or("no tab")?);
    w.ui("tab.move", json!({ "id": pop2.0, "to": 2 }))?;
    w.ui("tab.close", json!({ "id": pop2.0 }))?;
    assert_eq!(w.selected(), Some(a));
    // An opener that went: the strip neighbour, as for any tab.
    w.web_event(opened(a, 3, "https://login.example/third", true)?)?;
    let pop3 = TabId(*w.ids().iter().max().ok_or("no tab")?);
    w.ui("tab.move", json!({ "id": pop3.0, "to": 0 }))?;
    w.ui("tab.close", json!({ "id": a.0 }))?;
    w.ui("tab.select", json!({ "id": pop3.0 }))?;
    w.ui("tab.close", json!({ "id": pop3.0 }))?;
    assert_eq!(w.selected(), Some(b));
    // A pop-up that is not selected closes without moving the selection.
    let c = w.open(json!({ "url": "https://c.example/" }))?;
    w.web_event(WebEvent::Opened {
        opener: c,
        surface: None,
        url: Some(url("https://c.example/linked")?),
        gesture: true,
        background: true,
    })?;
    let bg = TabId(*w.ids().iter().max().ok_or("no tab")?);
    w.ui("tab.select", json!({ "id": b.0 }))?;
    w.ui("tab.close", json!({ "id": bg.0 }))?;
    assert_eq!(w.selected(), Some(b));
    Ok(())
}

#[test]
fn private_bypass_does_not_apply_to_normal_tabs() -> Res<()> {
    let mut w = World::new()?;
    let normal = w.open(json!({ "url": "https://www.bad.example/" }))?;
    let private = w.open(json!({ "url": "https://www.bad.example/", "private": true }))?;
    let other_private = w.open(json!({
        "url": "https://img.bad.example/", "private": true, "background": true
    }))?;
    w.web_event(cert_error_on(normal, 1, "https://www.bad.example/")?)?;
    w.web_event(cert_error_on(private, 2, "https://www.bad.example/")?)?;
    w.web_event(cert_error_on(other_private, 3, "https://img.bad.example/")?)?;
    // **Visit anyway** in the private tab: the other private tab's warning goes with it, the
    // normal tab's still waits.
    w.ui("dialog.answer", json!({ "id": 2, "answer": "accept" }))?;
    assert_eq!(answers_to(&w, 2), [&DialogAnswer::Accept]);
    assert_eq!(answers_to(&w, 3), [&DialogAnswer::Accept]);
    assert!(answers_to(&w, 1).is_empty(), "the normal tab still asks");
    assert_eq!(w.tab(normal)?.dialogs.len(), 1);
    assert!(
        w.state()
            .cert_bypass
            .contains(&(true, "bad.example".to_owned()))
    );
    assert!(
        !w.state()
            .cert_bypass
            .contains(&(false, "bad.example".to_owned()))
    );
    // A later warning in a normal tab asks; one in a private tab does not.
    w.web_event(cert_error_on(normal, 4, "https://cdn.bad.example/")?)?;
    assert!(answers_to(&w, 4).is_empty());
    w.web_event(cert_error_on(private, 5, "https://cdn.bad.example/")?)?;
    assert_eq!(answers_to(&w, 5), [&DialogAnswer::Accept]);
    // And the reverse: the normal tab's own bypass never excuses a private tab.
    w.ui("dialog.answer", json!({ "id": 1, "answer": "accept" }))?;
    let fresh = w.open(json!({ "url": "https://new.bad.example/", "private": true }))?;
    w.ui("tab.close", json!({ "id": private.0 }))?;
    w.ui("tab.close", json!({ "id": other_private.0 }))?;
    w.web_event(cert_error_on(fresh, 6, "https://new.bad.example/")?)?;
    assert_eq!(
        answers_to(&w, 6),
        [&DialogAnswer::Accept],
        "the private kind's bypass is still there this run"
    );
    let mut w2 = World::new()?;
    let n = w2.open(json!({ "url": "https://www.bad.example/" }))?;
    let p = w2.open(json!({ "url": "https://www.bad.example/", "private": true }))?;
    w2.web_event(cert_error_on(n, 1, "https://www.bad.example/")?)?;
    w2.ui("dialog.answer", json!({ "id": 1, "answer": "accept" }))?;
    w2.web_event(cert_error_on(p, 2, "https://www.bad.example/")?)?;
    assert!(
        answers_to(&w2, 2).is_empty(),
        "a normal tab's bypass never excuses a private tab"
    );
    Ok(())
}

// ---- downloads (P3 Task 5) ---------------------------------------------------------------------

use emblem_domain::DownloadState;
use emblem_primitives::DownloadId;

/// `DownloadStarted` of download `id` on `tab`, a file `name` from `https://files.example/`.
fn started(tab: TabId, id: u64, name: &str) -> Res<WebEvent> {
    Ok(WebEvent::DownloadStarted {
        tab,
        id: DownloadId(id),
        url: Some(url(&format!("https://u:pw@files.example/{name}"))?),
        name: name.to_owned(),
        path: format!("/Downloads/{name}"),
        no_pause: false,
    })
}

/// `started`, from a server that cannot send the rest later (no ranges, or no `ETag` and no
/// `Last-Modified`): a pause would keep no resume data.
fn started_no_pause(tab: TabId, id: u64, name: &str) -> Res<WebEvent> {
    let mut e = started(tab, id, name)?;
    if let WebEvent::DownloadStarted { no_pause, .. } = &mut e {
        *no_pause = true;
    }
    Ok(e)
}

fn download_state(w: &World, id: u64) -> Option<DownloadState> {
    w.state()
        .downloads
        .entries
        .get(&DownloadId(id))
        .map(|d| d.state)
}

/// The download records the host was given, by id.
fn download_records(w: &World) -> Vec<(u64, bool)> {
    w.host
        .persisted
        .iter()
        .filter_map(|r| match r {
            Record::Download { id, entry, .. } => Some((id.0, entry.is_some())),
            _ => None,
        })
        .collect()
}

#[test]
fn private_download_never_persisted() -> Res<()> {
    let mut w = World::new()?;
    let normal = w.open(json!({ "url": "https://a.example/" }))?;
    let private: TabId = serde_json::from_value(w.ui("tab.newPrivate", json!({}))?["id"].clone())?;
    let mut bench = Tab::new(TabId(0), Millis(0));
    bench.origin = TabOrigin::Bench;
    w.web_event(started(normal, 1, "normal.bin")?)?;
    w.web_event(started(private, 2, "private-marker.bin")?)?;
    // A tab the state does not know (closed, or a pending view's): taken as private.
    w.web_event(started(TabId(99), 3, "ghost.bin")?)?;
    for id in 1..=3 {
        w.web_event(WebEvent::DownloadProgress {
            id: DownloadId(id),
            done: 5,
            total: Some(10),
        })?;
    }
    w.ui("download.pause", json!({ "id": 2 }))?;
    w.ui("download.resume", json!({ "id": 2 }))?;
    for id in 1..=3 {
        w.web_event(WebEvent::DownloadFinished { id: DownloadId(id) })?;
    }
    // Only the normal tab's download was written: started, then finished. Never its progress.
    assert_eq!(download_records(&w), [(1, true), (1, true)]);
    let text = format!("{:?}", w.host.persisted);
    assert!(
        !text.contains("private-marker") && !text.contains("ghost"),
        "{text}"
    );
    // The URL lost its credentials.
    assert!(!text.contains("pw@"), "{text}");
    assert_eq!(download_state(&w, 1), Some(DownloadState::Finished));
    let _ = bench;
    Ok(())
}

/// #84: a file the web engine holds waits for the person, who answers in its own panel.
#[test]
fn a_held_download_is_asked_about_in_its_own_tab() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let b = w.open(json!({ "url": "https://b.example/" }))?;
    w.web_event(started(a, 1, "tool.exe")?)?;
    w.web_event(started(a, 2, "other.exe")?)?;
    // Not held: there is nothing to ask.
    assert!(w.ui("download.keep", json!({ "id": 1 })).is_err());
    assert!(w.ui("download.openInEdge", json!({ "id": 1 })).is_err());
    assert_eq!(w.state().downloads.running(), 2);
    for id in 1..=2 {
        w.web_event(WebEvent::DownloadHeld {
            id: DownloadId(id),
            tab: Some(a),
        })?;
    }
    assert_eq!(
        w.state().downloads.running(),
        0,
        "it waits, it does not run"
    );
    assert!(w.ui("download.pause", json!({ "id": 1 })).is_err());
    assert!(w.script("download.keep", json!({ "id": 1 })).is_err());
    assert!(w.script("download.openInEdge", json!({ "id": 1 })).is_err());
    // Keep: its tab comes to the front and the web engine asks there. Nothing is kept yet.
    assert_eq!(w.state().strip.selected, Some(b));
    w.ui("download.keep", json!({ "id": 1 }))?;
    assert_eq!(w.state().strip.selected, Some(a));
    let asked = |w: &World| {
        w.count(|e| {
            matches!(
                e,
                Effect::AskToKeep {
                    id: DownloadId(1),
                    ..
                }
            )
        })
    };
    assert_eq!(asked(&w), 1);
    assert_eq!(download_state(&w, 1), Some(DownloadState::Running));
    // The person kept it there.
    w.web_event(WebEvent::DownloadFinished { id: DownloadId(1) })?;
    let kept = &w.state().downloads.entries[&DownloadId(1)];
    assert_eq!((kept.state, kept.held), (DownloadState::Finished, None));
    // The question did not show: only Microsoft Edge is left.
    w.web_event(WebEvent::DownloadHeld {
        id: DownloadId(2),
        tab: None,
    })?;
    assert!(w.ui("download.keep", json!({ "id": 2 })).is_err());
    w.ui("download.openInEdge", json!({ "id": 2 }))?;
    assert_eq!(
        w.count(
            |e| matches!(e, Effect::OpenExternal { url, confirmed: true }
            if url.as_str().starts_with("microsoft-edge:https://"))
        ),
        1
    );
    // Delete.
    w.ui("download.cancel", json!({ "id": 2 }))?;
    let deleted = &w.state().downloads.entries[&DownloadId(2)];
    assert_eq!(
        (deleted.state, deleted.held),
        (DownloadState::Cancelled, None)
    );
    // Started twice, finished, cancelled: the hold itself is never written.
    assert_eq!(download_records(&w).len(), 4);
    Ok(())
}

/// #84: with its tab closed, a held download can't be asked about here.
#[test]
fn a_held_download_of_a_closed_tab_is_not_asked_about() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    w.open(json!({ "url": "https://b.example/" }))?;
    w.web_event(started(a, 1, "tool.exe")?)?;
    w.web_event(WebEvent::DownloadHeld {
        id: DownloadId(1),
        tab: Some(a),
    })?;
    let d = w.state().downloads.entries[&DownloadId(1)].clone();
    assert_eq!(w.state().asks_in(&d), Some(a));
    w.ui("tab.close", json!({ "id": a }))?;
    assert_eq!(w.state().asks_in(&d), None);
    assert!(w.ui("download.keep", json!({ "id": 1 })).is_err());
    Ok(())
}

#[test]
fn private_download_vanishes_after_finish() -> Res<()> {
    let mut w = World::new()?;
    let private: TabId = serde_json::from_value(w.ui("tab.newPrivate", json!({}))?["id"].clone())?;
    w.web_event(started(private, 1, "a.bin")?)?;
    w.web_event(started(private, 2, "b.bin")?)?;
    w.web_event(started(private, 3, "c.bin")?)?;
    let entry = &w.state().downloads.entries[&DownloadId(1)];
    assert!(entry.private);
    // A script on a real world does not see it; a test world's would.
    let probe = w.script("window.probe", json!({}))?;
    assert_eq!(probe["downloads"], json!([]));
    // Paused, it is still listed.
    w.ui("download.pause", json!({ "id": 1 }))?;
    assert_eq!(download_state(&w, 1), Some(DownloadState::Paused));
    // Finished, failed or cancelled: gone.
    w.web_event(WebEvent::DownloadFinished { id: DownloadId(2) })?;
    w.web_event(WebEvent::DownloadFailed {
        id: DownloadId(3),
        resumable: false,
    })?;
    w.ui("download.cancel", json!({ "id": 1 }))?;
    assert!(w.state().downloads.entries.is_empty());
    assert!(download_records(&w).is_empty());

    // In a test world a script sees a private download while it runs.
    let mut t = World::test_world()?;
    let private: TabId = serde_json::from_value(t.ui("tab.newPrivate", json!({}))?["id"].clone())?;
    t.web_event(started(private, 7, "p.bin")?)?;
    let probe = t.script("window.probe", json!({}))?;
    assert_eq!(
        probe["downloads"],
        json!([{ "id": 7, "name": "p.bin", "state": "running" }])
    );
    Ok(())
}

/// QA 0.1.0 (downloads 1): a click on Pause never ends in a failure the person cannot get out of.
/// A download whose server cannot send the rest later is never paused: the engine refuses,
/// sends the web engine nothing, and the download runs on to its end.
#[test]
fn a_download_that_cannot_resume_is_never_paused() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    w.web_event(started_no_pause(a, 1, "slow.bin")?)?;
    assert!(w.state().downloads.entries[&DownloadId(1)].no_pause);
    let pauses = |w: &World| w.count(|e| matches!(e, Effect::PauseDownload { .. }));
    let refused = w.ui("download.pause", json!({ "id": 1 }));
    assert_eq!(
        refused.as_ref().err().map(|e| e.code),
        Some(ErrorCode::Unavailable),
        "{refused:?}"
    );
    assert_eq!(pauses(&w), 0, "the web engine was not asked to stop it");
    assert_eq!(download_state(&w, 1), Some(DownloadState::Running));
    w.web_event(WebEvent::DownloadFinished { id: DownloadId(1) })?;
    assert_eq!(download_state(&w, 1), Some(DownloadState::Finished));

    // One that can resume still pauses as before.
    w.web_event(started(a, 2, "ranged.bin")?)?;
    assert!(!w.state().downloads.entries[&DownloadId(2)].no_pause);
    w.ui("download.pause", json!({ "id": 2 }))?;
    assert_eq!(pauses(&w), 1);
    assert_eq!(download_state(&w, 2), Some(DownloadState::Paused));
    Ok(())
}

/// QA 0.1.0 (downloads 1): a pause that WebKit answered with no resume data (a server that said it
/// takes ranges and then did not) ends as a failure that cannot resume, never as a row stuck on
/// Paused with a Resume that cannot work.
#[test]
fn a_pause_that_kept_no_data_is_a_failure_that_cannot_resume() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    w.web_event(started(a, 1, "a.bin")?)?;
    w.ui("download.pause", json!({ "id": 1 }))?;
    // The pause's own report with data changes nothing.
    w.web_event(WebEvent::DownloadFailed {
        id: DownloadId(1),
        resumable: true,
    })?;
    assert_eq!(download_state(&w, 1), Some(DownloadState::Paused));
    // With none: failed for good.
    w.web_event(WebEvent::DownloadFailed {
        id: DownloadId(1),
        resumable: false,
    })?;
    assert_eq!(
        download_state(&w, 1),
        Some(DownloadState::Failed { resumable: false })
    );
    assert!(w.ui("download.resume", json!({ "id": 1 })).is_err());
    Ok(())
}

#[test]
fn progress_only_watched_while_page_visible() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    w.web_event(started(a, 1, "a.bin")?)?;
    assert!(w.web.watch_downloads.is_empty());
    // The page comes on screen: watched. Opening it again (it is shown already): nothing new.
    let page = open_page(&mut w, "downloads")?;
    assert_eq!(w.web.watch_downloads, [true]);
    open_page(&mut w, "downloads")?;
    assert_eq!(w.web.watch_downloads, [true]);
    w.web_event(WebEvent::DownloadProgress {
        id: DownloadId(1),
        done: 3,
        total: Some(9),
    })?;
    // Another tab: not watched. Back: watched again. Closed: not.
    w.ui("tab.select", json!({ "id": a.0 }))?;
    assert_eq!(w.web.watch_downloads, [true, false]);
    w.ui("tab.select", json!({ "id": page.0 }))?;
    w.ui("tab.close", json!({ "id": page.0 }))?;
    assert_eq!(w.web.watch_downloads, [true, false, true, false]);
    // Another internal page is not the downloads page.
    open_page(&mut w, "history")?;
    assert_eq!(w.web.watch_downloads, [true, false, true, false]);
    // The progress it was sent shows; the same values again change nothing.
    let d = &w.state().downloads.entries[&DownloadId(1)];
    assert_eq!((d.done, d.total), (3, Some(9)));
    let before = w.state().downloads.clone();
    w.web_event(WebEvent::DownloadProgress {
        id: DownloadId(1),
        done: 3,
        total: Some(9),
    })?;
    assert_eq!(w.state().downloads, before);
    Ok(())
}

#[test]
fn pause_resume_cancel_states() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    w.web_event(started(a, 1, "a.bin")?)?;
    let id = DownloadId(1);
    // Resume or cancel what is not paused or live: refused.
    assert_eq!(
        code(w.ui("download.resume", json!({ "id": 1 })))?,
        ErrorCode::Unavailable
    );
    assert_eq!(
        code(w.ui("download.pause", json!({ "id": 9 })))?,
        ErrorCode::NotFound
    );
    w.ui("download.pause", json!({ "id": 1 }))?;
    assert_eq!(download_state(&w, 1), Some(DownloadState::Paused));
    assert_eq!(
        code(w.ui("download.pause", json!({ "id": 1 })))?,
        ErrorCode::Unavailable
    );
    // The web engine kept resume data: its "failure" is the pause itself.
    w.web_event(WebEvent::DownloadFailed {
        id,
        resumable: true,
    })?;
    assert_eq!(download_state(&w, 1), Some(DownloadState::Paused));
    w.ui("download.resume", json!({ "id": 1 }))?;
    assert_eq!(download_state(&w, 1), Some(DownloadState::Running));
    // A network failure with resume data: resumable.
    w.web_event(WebEvent::DownloadFailed {
        id,
        resumable: true,
    })?;
    assert_eq!(
        download_state(&w, 1),
        Some(DownloadState::Failed { resumable: true })
    );
    w.ui("download.resume", json!({ "id": 1 }))?;
    // A pause that left no resume data: failed, not resumable.
    w.ui("download.pause", json!({ "id": 1 }))?;
    w.web_event(WebEvent::DownloadFailed {
        id,
        resumable: false,
    })?;
    assert_eq!(
        download_state(&w, 1),
        Some(DownloadState::Failed { resumable: false })
    );
    assert_eq!(
        code(w.ui("download.resume", json!({ "id": 1 })))?,
        ErrorCode::Unavailable
    );
    // Cancel: for good; the web engine's report of it changes nothing.
    w.web_event(started(a, 2, "b.bin")?)?;
    w.ui("download.cancel", json!({ "id": 2 }))?;
    w.web_event(WebEvent::DownloadFailed {
        id: DownloadId(2),
        resumable: false,
    })?;
    w.web_event(WebEvent::DownloadFinished { id: DownloadId(2) })?;
    assert_eq!(download_state(&w, 2), Some(DownloadState::Cancelled));
    assert_eq!(
        code(w.ui("download.cancel", json!({ "id": 2 })))?,
        ErrorCode::Unavailable
    );
    assert_eq!(
        w.web.download_effects,
        [
            Effect::PauseDownload { id },
            Effect::ResumeDownload { id },
            Effect::ResumeDownload { id },
            Effect::PauseDownload { id },
            Effect::CancelDownload { id: DownloadId(2) },
        ]
    );
    // Reveal, remove (a live one is cancelled first), clear (never a live one).
    w.ui("download.reveal", json!({ "id": 2 }))?;
    assert_eq!(
        w.web.applied.last(),
        Some(&Effect::RevealInFinder {
            path: "/Downloads/b.bin".to_owned()
        })
    );
    w.web_event(started(a, 3, "c.bin")?)?;
    w.web_event(started(a, 4, "d.bin")?)?;
    w.ui("download.remove", json!({ "id": 3 }))?;
    assert_eq!(
        w.web.download_effects.last(),
        Some(&Effect::CancelDownload { id: DownloadId(3) })
    );
    let cleared = w.ui("download.clear", json!({}))?;
    assert_eq!(cleared, json!({ "removed": 2 }));
    let left: Vec<u64> = w.state().downloads.entries.keys().map(|d| d.0).collect();
    assert_eq!(left, [4]);
    // Removals are written as removals.
    let removed: Vec<u64> = download_records(&w)
        .into_iter()
        .filter(|(_, kept)| !kept)
        .map(|(id, _)| id)
        .collect();
    assert_eq!(removed, [3, 1, 2]);
    Ok(())
}

#[test]
fn download_start_for_test_is_test_world_only() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let params = json!({ "id": a.0, "url": "https://files.example/x.bin" });
    assert_eq!(
        code(w.script("download.startForTest", params.clone()))?,
        ErrorCode::Unavailable
    );
    assert!(w.web.download_effects.is_empty());
    let mut t = World::test_world()?;
    let a = t.open(json!({ "url": "https://a.example/" }))?;
    let params = json!({ "id": a.0, "url": "https://files.example/x.bin" });
    t.script("download.startForTest", params)?;
    assert_eq!(
        t.web.download_effects,
        [Effect::StartDownload {
            tab: a,
            url: url("https://files.example/x.bin")?
        }]
    );
    // Not from the window, and not for an internal page.
    assert_eq!(
        code(t.ui(
            "download.startForTest",
            json!({ "id": a.0, "url": "https://f.example/" })
        ))?,
        ErrorCode::SurfaceDenied
    );
    let page = open_page(&mut t, "downloads")?;
    let params = json!({ "id": page.0, "url": "https://files.example/x.bin" });
    assert_eq!(
        code(t.script("download.startForTest", params))?,
        ErrorCode::Unavailable
    );
    Ok(())
}

#[test]
fn a_download_does_not_hold_up_its_tabs_load() -> Res<()> {
    // The web engine ends a load that became a download (`LoadFinished`): the tab is not
    // loading any more and `tab.wait` answers.
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    w.web_event(WebEvent::LoadFinished { tab: a })?;
    w.ui(
        "tab.navigate",
        json!({ "id": a.0, "url": "https://files.example/x.bin" }),
    )?;
    assert!(w.tab(a)?.loading);
    let reply = w.pending(
        "tab.wait",
        json!({ "id": a.0, "timeout_ms": 60_000 }),
        Call::script(),
    )?;
    w.web_event(started(a, 1, "x.bin")?)?;
    w.web_event(WebEvent::LoadFinished { tab: a })?;
    assert_eq!(w.answers(reply), [&Ok(Value::Null)]);
    assert!(!w.tab(a)?.loading);
    assert_eq!(download_state(&w, 1), Some(DownloadState::Running));
    Ok(())
}

// ---- downloads, fix round 1 ----------------------------------------------------------------------

fn download_dialog(tab: TabId, id: u64, site: &str) -> Res<WebEvent> {
    Ok(WebEvent::Dialog {
        tab,
        id: DialogId(id),
        kind: DialogKind::Download {
            site: site.to_owned(),
            name: "x.bin".to_owned(),
        },
        origin: url(&format!("https://{site}/"))?,
    })
}

#[test]
fn gestureless_download_asks_first_and_allow_is_per_site_and_privacy() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://files.example/" }))?;
    let p: TabId = serde_json::from_value(w.ui("tab.newPrivate", json!({}))?["id"].clone())?;
    // A page's dialog needs a page: the private tab (blank, so no view) gets one first.
    w.ui("tab.navigate", json!({ "url": "https://files.example/" }))?;
    w.ui("tab.select", json!({ "id": a.0 }))?;
    w.web_event(download_dialog(a, 1, "files.example")?)?;
    let probe = w.script("window.probe", json!({}))?;
    assert_eq!(probe["tabs"][0]["dialogs"], json!(["download"]));
    // Cancel: the web engine answers nil, nothing allowed.
    w.ui("dialog.answer", json!({ "id": 1, "answer": "cancel" }))?;
    assert_eq!(
        w.web.dialog_answers.last(),
        Some(&(DialogId(1), DialogAnswer::Cancel))
    );
    assert!(w.state().download_allow.is_empty());
    // Download: allowed for the site, for normal tabs, for the run (never written).
    w.web_event(download_dialog(a, 2, "files.example")?)?;
    let written = w.host.persisted.len();
    w.ui("dialog.answer", json!({ "id": 2, "answer": "accept" }))?;
    assert_eq!(
        w.web.dialog_answers.last(),
        Some(&(DialogId(2), DialogAnswer::Accept))
    );
    assert_eq!(w.host.persisted.len(), written);
    // The next one from that site in a normal tab: accepted at once, never queued.
    w.web_event(download_dialog(a, 3, "files.example")?)?;
    assert_eq!(
        w.web.dialog_answers.last(),
        Some(&(DialogId(3), DialogAnswer::Accept))
    );
    assert!(w.tab(a)?.dialogs.is_empty());
    // Another site, or the same site in a private tab: asks.
    w.web_event(download_dialog(a, 4, "other.example")?)?;
    w.web_event(download_dialog(p, 5, "files.example")?)?;
    assert_eq!(w.tab(a)?.dialogs.len(), 1);
    assert_eq!(w.tab(p)?.dialogs.len(), 1);
    Ok(())
}

// ---- camera and microphone (#80) -----------------------------------------------------------------

fn capture_dialog(tab: TabId, id: u64, origin: &str, what: Capture) -> Res<WebEvent> {
    Ok(WebEvent::Dialog {
        tab,
        id: DialogId(id),
        kind: DialogKind::Permission { what },
        origin: url(origin)?,
    })
}

/// A world with `flags.site_permissions` on (`on`) or off, and a normal tab on Meet.
fn capture_world(on: bool) -> Res<(World, TabId)> {
    let mut settings = Settings::default();
    settings.flags.site_permissions = on;
    let mut w = World::with_state(BrowserState {
        settings,
        ..BrowserState::default()
    })?;
    let a = w.open(json!({ "url": "https://meet.example/abc" }))?;
    Ok((w, a))
}

fn last_answer(w: &World) -> Option<&(DialogId, DialogAnswer)> {
    w.web.dialog_answers.last()
}

#[test]
fn capture_is_refused_at_once_while_the_flag_is_off() -> Res<()> {
    let (mut w, a) = capture_world(false)?;
    let written = w.host.persisted.len();
    w.web_event(capture_dialog(
        a,
        1,
        "https://meet.example/",
        Capture::CameraAndMicrophone,
    )?)?;
    assert_eq!(last_answer(&w), Some(&(DialogId(1), DialogAnswer::Cancel)));
    assert!(w.tab(a)?.dialogs.is_empty(), "nothing is asked (R6)");
    assert!(w.state().settings.camera_sites.is_empty());
    assert_eq!(w.host.persisted.len(), written);
    Ok(())
}

#[test]
fn capture_asks_and_allow_is_kept_for_that_exact_site() -> Res<()> {
    let (mut w, a) = capture_world(true)?;
    w.web_event(capture_dialog(
        a,
        1,
        "https://meet.example/",
        Capture::Camera,
    )?)?;
    let probe = w.script("window.probe", json!({}))?;
    assert_eq!(probe["tabs"][0]["dialogs"], json!(["permission"]));
    // Don't allow: this request only; nothing is kept, and the next request asks again.
    w.ui("dialog.answer", json!({ "id": 1, "answer": "cancel" }))?;
    assert_eq!(last_answer(&w), Some(&(DialogId(1), DialogAnswer::Cancel)));
    assert!(w.state().settings.camera_sites.is_empty());
    w.web_event(capture_dialog(
        a,
        2,
        "https://meet.example/",
        Capture::Camera,
    )?)?;
    assert_eq!(w.tab(a)?.dialogs.len(), 1, "asked again");
    // Allow: the page gets it, and the site is in the settings, written.
    w.ui("dialog.answer", json!({ "id": 2, "answer": "accept" }))?;
    assert_eq!(last_answer(&w), Some(&(DialogId(2), DialogAnswer::Accept)));
    assert_eq!(
        w.state().settings.camera_sites,
        BTreeSet::from(["meet.example".to_owned()])
    );
    assert!(w.state().settings.microphone_sites.is_empty());
    assert!(matches!(
        w.host.persisted.last(),
        Some(Record::Settings(s)) if s.camera_sites.contains("meet.example")
    ));
    // The camera again: no question. The microphone, or the camera for another host of the same
    // domain: a question.
    w.web_event(capture_dialog(
        a,
        3,
        "https://MEET.example./",
        Capture::Camera,
    )?)?;
    assert_eq!(last_answer(&w), Some(&(DialogId(3), DialogAnswer::Accept)));
    assert!(w.tab(a)?.dialogs.is_empty());
    w.web_event(capture_dialog(
        a,
        4,
        "https://meet.example/",
        Capture::Microphone,
    )?)?;
    w.web_event(capture_dialog(
        a,
        5,
        "https://other.meet.example/",
        Capture::Camera,
    )?)?;
    assert_eq!(w.tab(a)?.dialogs.len(), 2);
    // Taking the site off the list in Settings: it asks again.
    w.ui("dialog.answer", json!({ "id": 4, "answer": "cancel" }))?;
    w.ui("dialog.answer", json!({ "id": 5, "answer": "cancel" }))?;
    w.ui(
        "settings.set",
        json!({ "key": "camera_sites", "value": [] }),
    )?;
    w.web_event(capture_dialog(
        a,
        6,
        "https://meet.example/",
        Capture::Camera,
    )?)?;
    assert_eq!(w.tab(a)?.dialogs.len(), 1);
    Ok(())
}

#[test]
fn allowing_both_answers_the_other_question_of_that_site() -> Res<()> {
    // WebView2 asks once per device: Meet's camera and microphone wait as two questions.
    let (mut w, a) = capture_world(true)?;
    w.web_event(capture_dialog(
        a,
        1,
        "https://meet.example/",
        Capture::Camera,
    )?)?;
    w.web_event(capture_dialog(
        a,
        2,
        "https://meet.example/",
        Capture::Microphone,
    )?)?;
    w.web_event(capture_dialog(
        a,
        3,
        "https://other.example/",
        Capture::Microphone,
    )?)?;
    // Allow the camera: the microphone still asks.
    w.ui("dialog.answer", json!({ "id": 1, "answer": "accept" }))?;
    let waiting: Vec<u64> = w.tab(a)?.dialogs.iter().map(|d| d.id.0).collect();
    assert_eq!(waiting, [2, 3]);
    // Allow the microphone: only that site's question goes.
    w.ui("dialog.answer", json!({ "id": 2, "answer": "accept" }))?;
    let waiting: Vec<u64> = w.tab(a)?.dialogs.iter().map(|d| d.id.0).collect();
    assert_eq!(waiting, [3]);
    // A request for both (WebKit's) after that: no question.
    w.web_event(capture_dialog(
        a,
        4,
        "https://meet.example/",
        Capture::CameraAndMicrophone,
    )?)?;
    assert_eq!(last_answer(&w), Some(&(DialogId(4), DialogAnswer::Accept)));
    // And one Allow on a request for both answers a camera question waiting in another tab.
    let b = w.open(json!({ "url": "https://call.example/" }))?;
    w.web_event(capture_dialog(
        b,
        5,
        "https://call.example/",
        Capture::Camera,
    )?)?;
    w.web_event(capture_dialog(
        a,
        6,
        "https://call.example/",
        Capture::CameraAndMicrophone,
    )?)?;
    w.ui("tab.select", json!({ "id": a.0 }))?;
    w.ui("dialog.answer", json!({ "id": 6, "answer": "accept" }))?;
    assert!(w.tab(b)?.dialogs.is_empty());
    assert!(
        w.web
            .dialog_answers
            .contains(&(DialogId(5), DialogAnswer::Accept))
    );
    Ok(())
}

#[test]
fn a_private_tabs_allow_is_kept_for_the_run_only_and_apart() -> Res<()> {
    let (mut w, a) = capture_world(true)?;
    let p: TabId = serde_json::from_value(w.ui("tab.newPrivate", json!({}))?["id"].clone())?;
    w.ui("tab.navigate", json!({ "url": "https://meet.example/" }))?;
    let written = w.host.persisted.len();
    w.web_event(capture_dialog(
        p,
        1,
        "https://meet.example/",
        Capture::Camera,
    )?)?;
    w.ui("dialog.answer", json!({ "id": 1, "answer": "accept" }))?;
    assert_eq!(last_answer(&w), Some(&(DialogId(1), DialogAnswer::Accept)));
    // R4: not in the settings, nothing written.
    assert!(w.state().settings.camera_sites.is_empty());
    assert_eq!(w.host.persisted.len(), written);
    // Private tabs: no question now. A normal tab: still asked.
    w.web_event(capture_dialog(
        p,
        2,
        "https://meet.example/",
        Capture::Camera,
    )?)?;
    assert_eq!(last_answer(&w), Some(&(DialogId(2), DialogAnswer::Accept)));
    w.web_event(capture_dialog(
        a,
        3,
        "https://meet.example/",
        Capture::Camera,
    )?)?;
    assert_eq!(w.tab(a)?.dialogs.len(), 1);
    // And a normal tab's Allow does not reach a private tab.
    w.ui("tab.select", json!({ "id": a.0 }))?;
    w.ui("dialog.answer", json!({ "id": 3, "answer": "accept" }))?;
    w.web_event(capture_dialog(
        p,
        4,
        "https://meet.example/",
        Capture::Microphone,
    )?)?;
    assert_eq!(w.tab(p)?.dialogs.len(), 1);
    Ok(())
}

#[test]
fn a_page_with_no_host_is_refused() -> Res<()> {
    let (mut w, a) = capture_world(true)?;
    w.web_event(capture_dialog(
        a,
        1,
        "file:///Users/x/call.html",
        Capture::Camera,
    )?)?;
    assert_eq!(last_answer(&w), Some(&(DialogId(1), DialogAnswer::Cancel)));
    assert!(w.tab(a)?.dialogs.is_empty());
    Ok(())
}

#[test]
fn popup_download_is_persisted_and_its_blank_tab_closes() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://files.example/" }))?;
    w.web_event(opened(a, 1, "https://files.example/x.bin", true)?)?;
    let child = TabId(w.ids()[1]);
    assert_eq!(w.web.adopted, [(child, pending(1))]);
    // The pop-up's only navigation became a download: its events come under its tab.
    w.web_event(started(child, 1, "x.bin")?)?;
    w.web_event(WebEvent::CloseRequested { tab: child })?;
    assert!(w.state().strip.get(child).is_none(), "the blank tab closed");
    w.web_event(WebEvent::DownloadFinished { id: DownloadId(1) })?;
    let d = &w.state().downloads.entries[&DownloadId(1)];
    assert!(!d.private);
    assert_eq!(d.state, DownloadState::Finished);
    assert_eq!(download_records(&w), [(1, true), (1, true)]);
    Ok(())
}

#[test]
fn remove_lets_resume_data_go_and_long_fields_are_cut() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    w.web_event(WebEvent::DownloadStarted {
        tab: a,
        id: DownloadId(1),
        url: Some(url(&format!("https://a.example/{}", "u".repeat(9000)))?),
        name: "n".repeat(3000),
        path: "/d/x".to_owned(),
        no_pause: false,
    })?;
    let d = &w.state().downloads.entries[&DownloadId(1)];
    assert_eq!(d.name.len(), 1024);
    assert_eq!(d.from, None);
    w.web_event(WebEvent::DownloadFailed {
        id: DownloadId(1),
        resumable: true,
    })?;
    w.ui("download.remove", json!({ "id": 1 }))?;
    assert_eq!(
        w.web.download_effects.last(),
        Some(&Effect::CancelDownload { id: DownloadId(1) })
    );
    // A finished row's removal sends nothing to the web engine.
    w.web_event(started(a, 2, "b.bin")?)?;
    w.web_event(WebEvent::DownloadFinished { id: DownloadId(2) })?;
    let before = w.web.download_effects.len();
    w.ui("download.remove", json!({ "id": 2 }))?;
    assert_eq!(w.web.download_effects.len(), before);
    Ok(())
}

// ---- the history page and Clear History (P3 Task 6) ---------------------------------------------

const DAY: u64 = 86_400_000;
const HOUR: u64 = 3_600_000;

/// Tab `tab` commits `page` at `at` (the clock is set to it), finishes loading and gets its title.
fn visit_at(w: &mut World, tab: TabId, at: u64, page: &str, title: &str) -> Res<()> {
    w.clock.set(at);
    w.web_event(WebEvent::Committed {
        tab,
        url: url(page)?,
    })?;
    w.web_event(WebEvent::LoadFinished { tab })?;
    w.web_event(WebEvent::Title {
        tab,
        title: title.to_owned(),
    })?;
    Ok(())
}

/// What `history.search` answered, as `(day, titles)` in the order given.
fn days_of(answer: &Value) -> Res<Vec<(i64, Vec<String>)>> {
    answer["days"]
        .as_array()
        .ok_or("no days")?
        .iter()
        .map(|d| {
            let day = d["day"].as_i64().ok_or("no day")?;
            let titles = d["rows"]
                .as_array()
                .ok_or("no rows")?
                .iter()
                .map(|r| r["title"].as_str().unwrap_or_default().to_owned())
                .collect();
            Ok((day, titles))
        })
        .collect()
}

fn rows_in(answer: &Value) -> usize {
    answer["days"].as_array().map_or(0, |days| {
        days.iter()
            .filter_map(|d| d["rows"].as_array())
            .map(Vec::len)
            .sum()
    })
}

#[test]
fn search_groups_by_day() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://start.example/" }))?;
    visit_at(
        &mut w,
        a,
        10 * DAY + HOUR,
        "https://news.example/a",
        "Alpha",
    )?;
    visit_at(
        &mut w,
        a,
        10 * DAY + 7 * HOUR,
        "https://news.example/b",
        "Beta",
    )?;
    visit_at(&mut w, a, 11 * DAY + 1_000, "https://shop.example/", "Shop")?;
    visit_at(
        &mut w,
        a,
        13 * DAY,
        "https://www.news.example/c?x=1#top",
        "Gamma",
    )?;
    w.clock.set(13 * DAY + 5_000);

    // Newest day first, newest page first within a day; `today` is the day of the clock.
    let all = w.ui("history.search", json!({ "text": "" }))?;
    assert_eq!(all["today"], json!(13));
    assert_eq!(all["matched"], json!(4));
    assert_eq!(
        days_of(&all)?,
        [
            (13, vec!["Gamma".to_owned()]),
            (11, vec!["Shop".to_owned()]),
            (10, vec!["Beta".to_owned(), "Alpha".to_owned()]),
        ]
    );
    // A row says what the page is and where it is: no credentials, no fragment, no `www.`.
    let row = &all["days"][0]["rows"][0];
    assert_eq!(row["key"], json!("https://www.news.example/c?x=1"));
    assert_eq!(row["url"], json!("https://www.news.example/c?x=1"));
    assert_eq!(row["site"], json!("news.example"));
    assert_eq!(row["at"], json!(13 * DAY));
    assert_eq!(row["count"], json!(1));

    // The person's own clock, an hour behind UTC: the visit a second into day 11 is still day
    // 10 for them, the one at midnight of day 13 is day 12, and so is now.
    let behind = w.ui(
        "history.search",
        json!({ "text": "", "tz_offset_min": -60 }),
    )?;
    assert_eq!(behind["today"], json!(12));
    assert_eq!(
        days_of(&behind)?,
        [
            (12, vec!["Gamma".to_owned()]),
            (
                10,
                vec!["Shop".to_owned(), "Beta".to_owned(), "Alpha".to_owned()]
            ),
        ]
    );

    // The fuzzy ranker picks what is shown (a title or an address, a typo forgiven).
    let news = w.ui("history.search", json!({ "text": "news" }))?;
    assert_eq!(news["matched"], json!(3));
    assert_eq!(
        days_of(&news)?,
        [
            (13, vec!["Gamma".to_owned()]),
            (10, vec!["Beta".to_owned(), "Alpha".to_owned()]),
        ]
    );
    let by_title = w.ui("history.search", json!({ "text": "shop" }))?;
    assert_eq!(days_of(&by_title)?, [(11, vec!["Shop".to_owned()])]);
    let none = w.ui("history.search", json!({ "text": "zzzzqq" }))?;
    assert_eq!((none["matched"].clone(), rows_in(&none)), (json!(0), 0));

    // UI only: a script cannot read the history.
    assert_eq!(
        code(w.script("history.search", json!({ "text": "" })))?,
        ErrorCode::SurfaceDenied
    );
    Ok(())
}

#[test]
fn search_caps_at_200() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://start.example/" }))?;
    for i in 0..250_u64 {
        visit_at(
            &mut w,
            a,
            DAY + i * 1_000,
            &format!("https://pages.example/page-{i}"),
            &format!("Page {i}"),
        )?;
    }
    for text in ["", "page"] {
        let out = w.ui("history.search", json!({ "text": text }))?;
        assert_eq!(rows_in(&out), 200, "{text:?}");
        assert_eq!(out["matched"], json!(250), "{text:?}");
        // The 200 shown are the newest ones, newest first.
        let titles = &days_of(&out)?[0].1;
        assert_eq!(
            titles.first().map(String::as_str),
            Some("Page 249"),
            "{text:?}"
        );
        assert_eq!(
            titles.last().map(String::as_str),
            Some("Page 50"),
            "{text:?}"
        );
    }
    Ok(())
}

/// The records the host got, in order, as short words (`visit`, `removed`, `cleared`).
fn history_records(w: &World) -> Vec<String> {
    w.host
        .persisted
        .iter()
        .filter_map(|r| match r {
            Record::Visit { key, .. } => Some(format!("visit {key}")),
            Record::VisitRemoved { key } => Some(format!("removed {key}")),
            Record::HistoryCleared { since } => Some(format!("cleared {}", since.0)),
            _ => None,
        })
        .collect()
}

#[test]
fn history_remove_persists() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://start.example/" }))?;
    visit_at(&mut w, a, 5_000, "https://a.example/x", "A")?;
    visit_at(&mut w, a, 6_000, "https://b.example/", "B")?;
    let before = history_records(&w).len();

    w.ui("history.remove", json!({ "key": "https://a.example/x" }))?;
    let keys: Vec<&String> = w.state().history.entries.keys().collect();
    assert_eq!(keys, ["https://b.example/"]);
    // The store is told, after the visits it follows, and only about that page.
    assert_eq!(
        history_records(&w)[before..],
        ["removed https://a.example/x".to_owned()]
    );

    // A page that is not there, a script, and a bench tab's page: nothing.
    assert_eq!(
        code(w.ui("history.remove", json!({ "key": "https://nope.example/" })))?,
        ErrorCode::NotFound
    );
    assert_eq!(
        code(w.script("history.remove", json!({ "key": "https://b.example/" })))?,
        ErrorCode::SurfaceDenied
    );
    assert_eq!(history_records(&w).len(), before + 1);
    assert_eq!(w.state().history.len(), 1);

    // It stays out until the page is visited again.
    visit_at(&mut w, a, 7_000, "https://a.example/x", "A again")?;
    let entry = w
        .state()
        .history
        .entries
        .get("https://a.example/x")
        .ok_or("not back")?;
    assert_eq!((entry.count, entry.title.as_str()), (1, "A again"));
    Ok(())
}

#[test]
fn clear_history_wins_over_in_flight_visits() -> Res<()> {
    let mut w = World::new()?;
    // Tab a has a page; tab b has asked for one (its load began at 0) and has not got it yet.
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let b = w.open(json!({ "url": "https://slow.example/" }))?;
    visit_at(&mut w, a, 1_000, "https://a.example/", "A")?;
    assert_eq!(w.state().history.len(), 1);

    // The person clears everything at 2_000, then the load of b commits at 3_000.
    w.clock.set(2_000);
    let out = w.ui("history.clear", json!({ "range": "all" }))?;
    assert_eq!(out["removed"], json!(1));
    assert!(w.state().history.is_empty());
    assert_eq!(w.state().cleared_at, Millis(2_000));
    visit_at(&mut w, b, 3_000, "https://slow.example/", "Slow")?;
    assert!(
        w.state().history.is_empty(),
        "an in-flight load is not a visit after the clear"
    );
    assert_eq!(
        w.tab(b)?.url,
        Some(url("https://slow.example/")?),
        "the tab still shows it"
    );
    // The store hears of the clear and of nothing that comes back from the load.
    let records = history_records(&w);
    let at = records
        .iter()
        .position(|r| r == "cleared 0")
        .ok_or("no clear record")?;
    assert!(
        records[at + 1..].iter().all(|r| !r.starts_with("visit ")),
        "{records:?}"
    );

    // A newer load is a visit again: one the person asked for after the clear (the engine
    // stamps its start), and a page that navigates itself later.
    w.clock.set(4_000);
    w.ui(
        "tab.navigate",
        json!({ "id": b.0, "url": "https://after.example/" }),
    )?;
    visit_at(&mut w, b, 5_000, "https://after.example/", "After")?;
    visit_at(&mut w, b, 6_000, "https://link.example/", "Link")?;
    let keys: Vec<&String> = w.state().history.entries.keys().collect();
    assert_eq!(keys, ["https://after.example/", "https://link.example/"]);

    // A title that comes for a page the clear took does not bring it back either.
    w.clock.set(7_000);
    w.ui("history.clear", json!({ "range": "all" }))?;
    w.web_event(WebEvent::Title {
        tab: b,
        title: "Late title".to_owned(),
    })?;
    assert!(w.state().history.is_empty());
    Ok(())
}

#[test]
fn clear_ranges_take_the_pages_of_that_time() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://start.example/" }))?;
    visit_at(&mut w, a, 100, "https://old.example/", "Old")?;
    visit_at(&mut w, a, 5 * DAY, "https://week.example/", "Week")?;
    visit_at(
        &mut w,
        a,
        10 * DAY - 3 * HOUR,
        "https://today.example/",
        "Today",
    )?;
    visit_at(
        &mut w,
        a,
        10 * DAY - 10 * 60_000,
        "https://recent.example/",
        "Recent",
    )?;
    w.clock.set(10 * DAY);

    let hour = w.ui("history.clear", json!({ "range": "hour" }))?;
    assert_eq!(hour["removed"], json!(1));
    assert_eq!(w.state().history.len(), 3);
    assert!(history_records(&w).contains(&format!("cleared {}", 10 * DAY - HOUR)));
    let day = w.ui("history.clear", json!({ "range": "day" }))?;
    assert_eq!(day["removed"], json!(1));
    assert_eq!(w.state().history.len(), 2);
    assert_eq!(w.state().cleared_at, Millis(10 * DAY));
    let all = w.ui("history.clear", json!({ "range": "all" }))?;
    assert_eq!(all["removed"], json!(2));
    assert!(w.state().history.is_empty());
    assert_eq!(
        code(w.ui("history.clear", json!({ "range": "week" })))?,
        ErrorCode::BadParams
    );
    assert_eq!(
        code(w.script("history.clear", json!({ "range": "all" })))?,
        ErrorCode::SurfaceDenied
    );
    Ok(())
}

#[test]
fn a_clear_drops_the_icons_of_sites_with_no_page_left() -> Res<()> {
    let png = png_1x1().ok_or("no png")?;
    let (a_site, b_site) = (
        icon_key("https://a.example/")?,
        icon_key("https://b.example/")?,
    );
    let mut w = World::with_state(BrowserState {
        icons: [(a_site.clone(), png.clone()), (b_site.clone(), png)].into(),
        icons_persisted: [a_site.clone(), b_site.clone()].into(),
        ..BrowserState::default()
    })?;
    let t = w.open(json!({ "url": "https://start.example/" }))?;
    visit_at(&mut w, t, 100, "https://a.example/", "A")?;
    visit_at(&mut w, t, 10 * DAY - 60_000, "https://b.example/", "B")?;
    w.clock.set(10 * DAY);

    // A part of the history: the page of `b` (a minute old) goes, and with it the only page of
    // its site, so its icon goes; the page of `a` is left, so its icon stays.
    w.ui("history.clear", json!({ "range": "hour" }))?;
    assert_eq!(w.state().icons.keys().collect::<Vec<_>>(), [&a_site]);
    assert_eq!(
        w.state().icons_persisted.iter().collect::<Vec<_>>(),
        [&a_site]
    );
    // All of it: no site has a page left, so no icon stays, in memory or on disk (the store is
    // told by the same record).
    visit_at(
        &mut w,
        t,
        10 * DAY + 10,
        "https://a.example/again",
        "A again",
    )?;
    w.clock.set(10 * DAY + 20);
    w.ui("history.clear", json!({ "range": "all" }))?;
    assert!(w.state().icons.is_empty());
    assert!(w.state().icons_persisted.is_empty());
    Ok(())
}

#[test]
fn clear_all_forgets_where_downloads_came_from() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://start.example/" }))?;
    w.web_event(started(a, 1, "f.bin")?)?;
    w.web_event(WebEvent::DownloadFinished { id: DownloadId(1) })?;
    assert!(w.state().downloads.entries[&DownloadId(1)].from.is_some());
    w.clock.set(10 * DAY);
    // A part of the history leaves the downloads alone.
    w.ui("history.clear", json!({ "range": "day" }))?;
    assert!(w.state().downloads.entries[&DownloadId(1)].from.is_some());
    // All of it takes their addresses (the file and its row stay).
    w.ui("history.clear", json!({ "range": "all" }))?;
    let d = &w.state().downloads.entries[&DownloadId(1)];
    assert_eq!((d.from.clone(), d.name.as_str()), (None, "f.bin"));
    Ok(())
}

#[test]
fn clear_forgets_the_tabs_that_could_be_reopened() -> Res<()> {
    for range in ["hour", "day", "all"] {
        let mut w = World::new()?;
        w.open(json!({ "url": "https://a.example/" }))?;
        let b = w.open(json!({ "url": "https://b.example/" }))?;
        w.ui("tab.close", json!({ "id": b.0 }))?;
        w.clock.set(10 * DAY);
        w.ui("history.clear", json!({ "range": range }))?;
        // The closed tab's address is not kept for a reopen.
        assert_eq!(
            code(w.ui("tab.reopen", json!({})))?,
            ErrorCode::Unavailable,
            "{range}"
        );
        assert_eq!(w.ids().len(), 1, "{range}");
    }
    Ok(())
}

// ---- bookmarks (P3 Task 7) -----------------------------------------------------------------------

use emblem_domain::BookmarkTree;
use emblem_primitives::BookmarkId;

const ROOT: BookmarkId = BookmarkTree::ROOT;
const BAR: BookmarkId = BookmarkTree::BAR;

/// The bookmarks records the host got, in order.
fn bookmark_records(w: &World) -> Vec<&BookmarkTree> {
    w.host
        .persisted
        .iter()
        .filter_map(|r| match r {
            Record::Bookmarks(tree) => Some(tree),
            _ => None,
        })
        .collect()
}

/// A tab on `page` titled `title`: opened, committed and titled, as a page that loaded.
fn page_tab(w: &mut World, page: &str, title: &str) -> Res<TabId> {
    let tab = w.open(json!({ "url": page }))?;
    w.web_event(WebEvent::Committed {
        tab,
        url: url(page)?,
    })?;
    w.web_event(WebEvent::LoadFinished { tab })?;
    w.web_event(WebEvent::Title {
        tab,
        title: title.to_owned(),
    })?;
    Ok(tab)
}

/// The id `bookmark.add` / `bookmark.newFolder` answered.
fn answered_id(out: &Value) -> Res<BookmarkId> {
    Ok(serde_json::from_value(out["id"].clone())?)
}

/// `(title, url)` of the links in `folder`, in order.
fn links_in(w: &World, folder: BookmarkId) -> Vec<(String, String)> {
    let tree = &w.state().bookmarks;
    tree.children(folder)
        .iter()
        .filter_map(|id| match tree.get(*id).map(|i| (&i.title, &i.kind)) {
            Some((title, emblem_domain::bookmarks::Kind::Link(u))) => {
                Some((title.clone(), u.as_str().to_owned()))
            }
            _ => None,
        })
        .collect()
}

#[test]
fn bookmark_adds_the_selected_tab() -> Res<()> {
    let mut w = World::new()?;
    page_tab(&mut w, "https://rust-lang.org/", "Rust")?;
    let out = w.ui("bookmark.add", json!({}))?;
    let id = answered_id(&out)?;
    assert_eq!(out["created"], json!(true));
    // The flag is off: it goes into the root, with the tab's title and address.
    assert_eq!(
        links_in(&w, ROOT),
        [("Rust".to_owned(), "https://rust-lang.org/".to_owned())]
    );
    assert!(links_in(&w, BAR).is_empty());
    assert!(w.state().bookmarks.get(id).is_some());
    // It is written once, as the whole document.
    let written = bookmark_records(&w);
    assert_eq!(written.len(), 1);
    assert_eq!(*written[0], w.state().bookmarks);
    // A tab that has no title yet is called by its address.
    let bare = w.open(json!({ "url": "https://untitled.example/page" }))?;
    let out = w.ui("bookmark.add", json!({ "tab": bare.0 }))?;
    let bare_id = answered_id(&out)?;
    assert_eq!(
        w.state().bookmarks.get(bare_id).map(|i| i.title.as_str()),
        Some("https://untitled.example/page")
    );
    Ok(())
}

#[test]
fn bookmark_goes_to_the_bar_when_the_flag_is_on() -> Res<()> {
    let mut settings = Settings::default();
    settings.flags.bookmarks_bar = true;
    let mut w = World::with_state(BrowserState {
        settings,
        ..BrowserState::default()
    })?;
    page_tab(&mut w, "https://rust-lang.org/", "Rust")?;
    w.ui("bookmark.add", json!({}))?;
    assert_eq!(
        links_in(&w, BAR),
        [("Rust".to_owned(), "https://rust-lang.org/".to_owned())]
    );
    assert!(links_in(&w, ROOT).is_empty());
    Ok(())
}

#[test]
fn bookmark_from_private_tab_refused() -> Res<()> {
    let mut w = World::new()?;
    // The private tab is the selected one: the default target.
    let p = w.open(json!({ "url": "https://private-marker.example/secret", "private": true }))?;
    w.web_event(WebEvent::Committed {
        tab: p,
        url: url("https://private-marker.example/secret")?,
    })?;
    assert_eq!(w.selected(), Some(p));
    let written = w.host.persisted.len();
    assert_eq!(
        code(w.ui("bookmark.add", json!({})))?,
        ErrorCode::Unavailable
    );
    assert_eq!(
        code(w.ui("bookmark.add", json!({ "tab": p.0 })))?,
        ErrorCode::Unavailable
    );
    // The reason is one a person can read (the notice bar shows it).
    let refused = w.ui("bookmark.add", json!({})).unwrap_err();
    assert_eq!(refused.message, "nothing from this tab is kept");
    // R4: nothing was kept, in memory or on disk.
    assert!(w.state().bookmarks.is_empty());
    assert_eq!(w.host.persisted.len(), written);
    assert!(
        !serde_json::to_string(&w.state().bookmarks)?.contains("private-marker"),
        "the address is nowhere in the tree"
    );
    // A normal tab still works next to it.
    let n = page_tab(&mut w, "https://plain.example/", "Plain")?;
    w.ui("bookmark.add", json!({ "tab": n.0 }))?;
    w.ui("tab.select", json!({ "id": p.0 }))?;
    assert_eq!(
        code(w.ui("bookmark.add", json!({})))?,
        ErrorCode::Unavailable
    );
    assert_eq!(links_in(&w, ROOT).len(), 1);
    Ok(())
}

#[test]
fn bookmark_from_bench_tab_refused() -> Res<()> {
    let mut w = World::new()?;
    w.open(json!({ "url": "https://a.example/" }))?;
    // A script's tab is a bench tab: it never reaches the disk, and so is not bookmarked either.
    let out = w.script(
        "tab.new",
        json!({ "url": "https://bench-marker.example/", "background": false }),
    )?;
    let b: TabId = serde_json::from_value(out["id"].clone())?;
    assert_eq!(w.tab(b)?.origin, TabOrigin::Bench);
    let written = w.host.persisted.len();
    assert_eq!(
        code(w.ui("bookmark.add", json!({ "tab": b.0 })))?,
        ErrorCode::Unavailable
    );
    // The window may select it; the default target is then refused too.
    w.ui("tab.select", json!({ "id": b.0 }))?;
    assert_eq!(
        code(w.ui("bookmark.add", json!({})))?,
        ErrorCode::Unavailable
    );
    assert!(w.state().bookmarks.is_empty());
    assert_eq!(w.host.persisted.len(), written);
    Ok(())
}

#[test]
fn a_bookmark_is_edited_in_one_change() -> Res<()> {
    let mut w = World::new()?;
    page_tab(&mut w, "https://rust-lang.org/", "Rust")?;
    let id = answered_id(&w.ui("bookmark.add", json!({}))?)?;
    let folder = answered_id(&w.ui("bookmark.newFolder", json!({ "title": "Reading" }))?)?;
    let written = bookmark_records(&w).len();
    let edit = json!({
        "id": id, "title": "ภาษา Rust", "parent": folder, "url": "doc.rust-lang.org/book/",
    });
    w.ui("bookmark.edit", edit.clone())?;
    let after = [(
        "ภาษา Rust".to_owned(),
        "https://doc.rust-lang.org/book/".to_owned(),
    )];
    assert_eq!(links_in(&w, folder), after);
    assert!(links_in(&w, ROOT).is_empty());
    // One change on disk for the three, and none for a save that changes nothing.
    assert_eq!(bookmark_records(&w).len(), written + 1);
    w.ui("bookmark.edit", edit)?;
    assert_eq!(bookmark_records(&w).len(), written + 1);
    // The bookmark is the person's: no script reaches it.
    assert!(
        w.script(
            "bookmark.edit",
            json!({ "id": id, "title": "x", "parent": ROOT, "url": "https://x.example/" })
        )
        .is_err()
    );
    assert_eq!(links_in(&w, folder), after);
    Ok(())
}

#[test]
fn a_refused_bookmark_edit_saves_nothing_and_says_why() -> Res<()> {
    let mut w = World::new()?;
    page_tab(&mut w, "https://rust-lang.org/", "Rust")?;
    let id = answered_id(&w.ui("bookmark.add", json!({}))?)?;
    page_tab(&mut w, "https://other.example/", "Other")?;
    w.ui("bookmark.add", json!({}))?;
    let folder = answered_id(&w.ui("bookmark.newFolder", json!({ "title": "Gone" }))?)?;
    w.ui("bookmark.remove", json!({ "id": folder }))?;
    let before = w.state().bookmarks.clone();
    let written = w.host.persisted.len();
    for (parent, typed, why, words) in [
        (
            ROOT,
            "javascript:alert(1)",
            ErrorCode::BadParams,
            "only a web page (http or https) can be bookmarked",
        ),
        (
            ROOT,
            "two words",
            ErrorCode::BadParams,
            "only a web page (http or https) can be bookmarked",
        ),
        (
            folder,
            "https://rust-lang.org/",
            ErrorCode::NotFound,
            "that folder is no longer there",
        ),
        (
            ROOT,
            "https://other.example/",
            ErrorCode::BadParams,
            "this page is already in that folder",
        ),
    ] {
        let e = w
            .ui(
                "bookmark.edit",
                json!({ "id": id, "title": "New", "parent": parent, "url": typed }),
            )
            .unwrap_err();
        assert_eq!((e.code, e.message.as_str()), (why, words), "{typed}");
        assert_eq!(w.state().bookmarks, before, "{typed}");
    }
    assert_eq!(w.host.persisted.len(), written);
    Ok(())
}

#[test]
fn only_a_web_page_can_be_bookmarked() -> Res<()> {
    let mut w = World::new()?;
    // No tab at all, a blank tab, an internal page, about:blank and a file.
    assert_eq!(code(w.ui("bookmark.add", json!({})))?, ErrorCode::NotFound);
    let blank = w.open(json!({}))?;
    assert_eq!(
        code(w.ui("bookmark.add", json!({})))?,
        ErrorCode::Unavailable
    );
    assert_eq!(
        code(w.ui("bookmark.add", json!({ "tab": 999 })))?,
        ErrorCode::NotFound
    );
    let history = open_page(&mut w, "history")?;
    assert_eq!(
        code(w.ui("bookmark.add", json!({})))?,
        ErrorCode::Unavailable
    );
    assert_eq!(
        code(w.ui("bookmark.add", json!({ "tab": history.0 })))?,
        ErrorCode::Unavailable
    );
    for page in ["about:blank", "file:///etc/hosts"] {
        w.ui("tab.select", json!({ "id": blank.0 }))?;
        w.ui("tab.navigate", json!({ "url": page }))?;
        assert_eq!(
            code(w.ui("bookmark.add", json!({})))?,
            ErrorCode::Unavailable,
            "{page}"
        );
    }
    assert!(w.state().bookmarks.is_empty());
    assert!(bookmark_records(&w).is_empty());
    Ok(())
}

#[test]
fn duplicate_add_returns_existing() -> Res<()> {
    let mut w = World::new()?;
    page_tab(&mut w, "https://rust-lang.org/", "Rust")?;
    let first = w.ui("bookmark.add", json!({}))?;
    let written = bookmark_records(&w).len();
    // The same page again: the same bookmark, and nothing new is made or written.
    let again = w.ui("bookmark.add", json!({}))?;
    assert_eq!(answered_id(&again)?, answered_id(&first)?);
    assert_eq!(again["created"], json!(false));
    assert_eq!(links_in(&w, ROOT).len(), 1);
    assert_eq!(bookmark_records(&w).len(), written);
    Ok(())
}

#[test]
fn bookmark_tree_commands_move_rename_remove_and_make_folders() -> Res<()> {
    let mut w = World::new()?;
    page_tab(&mut w, "https://a.example/", "A")?;
    let a = answered_id(&w.ui("bookmark.add", json!({}))?)?;
    let folder = answered_id(&w.ui("bookmark.newFolder", json!({ "title": "Reading" }))?)?;
    assert_eq!(
        w.state().bookmarks.get(folder).and_then(|i| i.parent),
        Some(ROOT)
    );
    let inner = answered_id(&w.ui(
        "bookmark.newFolder",
        json!({ "title": "Inner", "parent": folder.0 }),
    )?)?;
    assert_eq!(
        w.state().bookmarks.get(inner).and_then(|i| i.parent),
        Some(folder)
    );

    w.ui("bookmark.move", json!({ "id": a.0, "parent": inner.0 }))?;
    assert_eq!(
        w.state().bookmarks.get(a).and_then(|i| i.parent),
        Some(inner)
    );
    w.ui(
        "bookmark.move",
        json!({ "id": a.0, "parent": BAR.0, "index": 0 }),
    )?;
    assert_eq!(links_in(&w, BAR).len(), 1);
    w.ui("bookmark.rename", json!({ "id": a.0, "title": "Alpha" }))?;
    assert_eq!(
        links_in(&w, BAR),
        [("Alpha".to_owned(), "https://a.example/".to_owned())]
    );
    w.ui(
        "bookmark.rename",
        json!({ "id": folder.0, "title": "Later" }),
    )?;
    let removed = w.ui("bookmark.remove", json!({ "id": folder.0 }))?;
    assert_eq!(removed["removed"], json!(2));
    assert!(w.state().bookmarks.get(inner).is_none());

    // Every change is the whole document, written; the last one is what the state holds.
    assert_eq!(bookmark_records(&w).len(), 8);
    assert_eq!(
        bookmark_records(&w).last().copied(),
        Some(&w.state().bookmarks)
    );

    // What is refused.
    for (cmd, params, want) in [
        (
            "bookmark.move",
            json!({ "id": 999, "parent": ROOT.0 }),
            ErrorCode::NotFound,
        ),
        (
            "bookmark.move",
            json!({ "id": a.0, "parent": 999 }),
            ErrorCode::NotFound,
        ),
        (
            "bookmark.move",
            json!({ "id": BAR.0, "parent": ROOT.0 }),
            ErrorCode::BadParams,
        ),
        (
            "bookmark.move",
            json!({ "id": a.0, "parent": a.0 }),
            ErrorCode::BadParams,
        ),
        (
            "bookmark.rename",
            json!({ "id": ROOT.0, "title": "x" }),
            ErrorCode::BadParams,
        ),
        (
            "bookmark.rename",
            json!({ "id": 999, "title": "x" }),
            ErrorCode::NotFound,
        ),
        (
            "bookmark.remove",
            json!({ "id": BAR.0 }),
            ErrorCode::BadParams,
        ),
        ("bookmark.remove", json!({ "id": 999 }), ErrorCode::NotFound),
        (
            "bookmark.newFolder",
            json!({ "title": "  " }),
            ErrorCode::BadParams,
        ),
        (
            "bookmark.newFolder",
            json!({ "title": "x", "parent": a.0 }),
            ErrorCode::BadParams,
        ),
        (
            "bookmark.newFolder",
            json!({ "title": "x", "parent": 999 }),
            ErrorCode::NotFound,
        ),
    ] {
        let before = bookmark_records(&w).len();
        assert_eq!(code(w.ui(cmd, params.clone()))?, want, "{cmd} {params}");
        assert_eq!(
            bookmark_records(&w).len(),
            before,
            "{cmd} {params}: nothing is written"
        );
    }
    Ok(())
}

#[test]
fn move_into_own_descendant_refused() -> Res<()> {
    let mut w = World::new()?;
    let a = answered_id(&w.ui("bookmark.newFolder", json!({ "title": "A" }))?)?;
    let b = answered_id(&w.ui("bookmark.newFolder", json!({ "title": "B", "parent": a.0 }))?)?;
    let c = answered_id(&w.ui("bookmark.newFolder", json!({ "title": "C", "parent": b.0 }))?)?;
    let before = w.state().bookmarks.clone();
    let written = bookmark_records(&w).len();
    for into in [a, b, c] {
        assert_eq!(
            code(w.ui("bookmark.move", json!({ "id": a.0, "parent": into.0 })))?,
            ErrorCode::BadParams,
            "{into:?}"
        );
    }
    assert_eq!(w.state().bookmarks, before);
    assert_eq!(bookmark_records(&w).len(), written);
    // Too deep is refused the same way.
    let mut deepest = c;
    while w.state().bookmarks.depth(deepest).is_some_and(|d| d < 32) {
        deepest = answered_id(&w.ui(
            "bookmark.newFolder",
            json!({ "title": "d", "parent": deepest.0 }),
        )?)?;
    }
    assert_eq!(
        code(w.ui(
            "bookmark.newFolder",
            json!({ "title": "d", "parent": deepest.0 })
        ))?,
        ErrorCode::BadParams
    );
    let loose = answered_id(&w.ui("bookmark.newFolder", json!({ "title": "loose" }))?)?;
    w.ui(
        "bookmark.newFolder",
        json!({ "title": "in", "parent": loose.0 }),
    )?;
    assert_eq!(
        code(w.ui(
            "bookmark.move",
            json!({ "id": loose.0, "parent": deepest.0 })
        ))?,
        ErrorCode::BadParams
    );
    Ok(())
}

#[test]
fn the_bookmark_commands_are_for_the_window_only() -> Res<()> {
    let mut w = World::test_world()?;
    page_tab(&mut w, "https://a.example/", "A")?;
    let id = answered_id(&w.ui("bookmark.add", json!({}))?)?;
    let written = bookmark_records(&w).len();
    for (cmd, params) in [
        ("bookmark.add", json!({})),
        ("bookmark.move", json!({ "id": id.0, "parent": BAR.0 })),
        ("bookmark.rename", json!({ "id": id.0, "title": "x" })),
        ("bookmark.remove", json!({ "id": id.0 })),
        ("bookmark.newFolder", json!({ "title": "x" })),
        ("bookmark.import", json!({ "html": "<DL></DL>" })),
        ("bookmark.export", json!({})),
    ] {
        // A script, even in a test world, cannot read or change the person's bookmarks.
        assert_eq!(
            code(w.script(cmd, params.clone()))?,
            ErrorCode::SurfaceDenied,
            "{cmd}"
        );
        assert_eq!(
            code(w.internal(cmd, params))?,
            ErrorCode::SurfaceDenied,
            "{cmd}"
        );
    }
    assert_eq!(bookmark_records(&w).len(), written);
    let registry = Registry::build(cmds::all())?;
    assert_eq!(
        registry.get("bookmark.export").ok_or("no export")?.kind(),
        Kind::Query
    );
    Ok(())
}

#[test]
fn bookmark_export_and_import_round_trip_through_the_commands() -> Res<()> {
    let mut w = World::new()?;
    page_tab(&mut w, "https://a.example/?x=1&y=2", "A & B <i>")?;
    w.ui("bookmark.add", json!({}))?;
    let f = answered_id(&w.ui("bookmark.newFolder", json!({ "title": "Reading" }))?)?;
    page_tab(&mut w, "https://b.example/", "B")?;
    let b = answered_id(&w.ui("bookmark.add", json!({}))?)?;
    w.ui("bookmark.move", json!({ "id": b.0, "parent": f.0 }))?;
    let applied = w.web.applied.len();
    let written = bookmark_records(&w).len();
    let exported = w.ui("bookmark.export", json!({}))?;
    let html = exported["html"].as_str().ok_or("no html")?.to_owned();
    assert!(
        html.starts_with("<!DOCTYPE NETSCAPE-Bookmark-file-1>"),
        "{html}"
    );
    assert!(html.contains("A &amp; B &lt;i&gt;"), "{html}");
    // A query: it changes and writes nothing, and does no I/O.
    assert_eq!(bookmark_records(&w).len(), written);
    assert_eq!(w.web.applied.len(), applied);

    // Into another profile: under one folder, so the file's own Bar does not meet this one's.
    let mut other = World::new()?;
    let out = other.ui("bookmark.import", json!({ "html": html }))?;
    // What the file held: the Bar, A, the folder and B. The folder they land in is the command's.
    assert_eq!(out["added"], json!(4), "{out}");
    assert_eq!(out["skipped"], json!(0));
    let tree = &other.state().bookmarks;
    let imported = tree
        .children(ROOT)
        .iter()
        .find(|id| tree.get(**id).is_some_and(|i| i.title == "Imported"))
        .copied()
        .ok_or("no Imported folder")?;
    let titles: Vec<String> = tree
        .links()
        .map(|(_, title, u)| format!("{title} {}", u.as_str()))
        .collect();
    assert_eq!(
        titles,
        [
            "A & B <i> https://a.example/?x=1&y=2",
            "B https://b.example/"
        ]
    );
    assert!(tree.depth(imported) == Some(1));
    assert_eq!(bookmark_records(&other).len(), 1);
    // Importing the same file again adds another Imported folder, whose links are all new
    // there: nothing is merged away that the person might want.
    let again = other.ui("bookmark.import", json!({ "html": exported["html"] }))?;
    assert_eq!(again["added"], json!(4));
    Ok(())
}

#[test]
fn import_drops_javascript_links() -> Res<()> {
    let mut w = World::new()?;
    let html = r#"<DL><p>
        <DT><A HREF="javascript:alert(document.cookie)">Bookmarklet</A>
        <DT><A HREF="data:text/html,<script>alert(1)</script>">Data</A>
        <DT><A HREF="file:///etc/passwd">File</A>
        <DT><A HREF="emblem://history">Internal</A>
        <DT><H3>Folder</H3><DL><p>
            <DT><A HREF="https://kept.example/">Kept</A>
            <DT><A HREF="javascript:void(0)">Nope</A>
        </DL></DL>"#;
    let out = w.ui("bookmark.import", json!({ "html": html }))?;
    assert_eq!(out["skipped"], json!(5), "{out}");
    let links: Vec<(String, String)> = w
        .state()
        .bookmarks
        .links()
        .map(|(_, t, u)| (t.to_owned(), u.as_str().to_owned()))
        .collect();
    assert_eq!(
        links,
        [("Kept".to_owned(), "https://kept.example/".to_owned())]
    );
    assert!(!serde_json::to_string(&w.state().bookmarks)?.contains("javascript"));
    assert!(!serde_json::to_string(&bookmark_records(&w))?.contains("javascript"));
    Ok(())
}

#[test]
fn import_refuses_a_file_that_is_too_big_too_deep_or_too_full() -> Res<()> {
    let mut w = World::new()?;
    let links: String = (0..20_001)
        .map(|n| format!(r#"<DT><A HREF="https://a.example/{n}">x</A>"#))
        .collect();
    let deep = "<DL><DT><H3>f</H3>".repeat(1_000);
    let huge = " ".repeat(4 * 1024 * 1024 + 1);
    for (what, html) in [
        ("too many", format!("<DL>{links}</DL>")),
        ("too deep", deep),
        ("too big", huge),
    ] {
        assert_eq!(
            code(w.ui("bookmark.import", json!({ "html": html })))?,
            ErrorCode::BadParams,
            "{what}"
        );
    }
    assert!(w.state().bookmarks.is_empty());
    assert!(bookmark_records(&w).is_empty());
    // A file that fits the file's limit but not what is left in the tree is `Unavailable`.
    let fill: String = (0..19_990)
        .map(|n| format!(r#"<DT><A HREF="https://f.example/{n}">x</A>"#))
        .collect();
    w.ui(
        "bookmark.import",
        json!({ "html": format!("<DL>{fill}</DL>") }),
    )?;
    let more: String = (0..100)
        .map(|n| format!(r#"<DT><A HREF="https://g.example/{n}">x</A>"#))
        .collect();
    let before = w.state().bookmarks.clone();
    assert_eq!(
        code(w.ui(
            "bookmark.import",
            json!({ "html": format!("<DL>{more}</DL>") })
        ))?,
        ErrorCode::Unavailable
    );
    assert_eq!(w.state().bookmarks, before);
    Ok(())
}

#[test]
fn a_document_that_would_pass_four_mib_is_refused() -> Res<()> {
    // 20,000 titles of 300 characters and addresses of 2,000: more than a document may hold
    // (4 MiB), so the store would set it aside. The command says no before it is kept.
    let mut w = World::new()?;
    let filler = "p".repeat(1_900);
    let mut refused = None;
    for chunk in 0..40 {
        let links: String = (0..100)
            .map(|n| {
                format!(
                    r#"<DT><A HREF="https://big.example/{chunk}/{n}/{filler}">{}</A>"#,
                    "t".repeat(300)
                )
            })
            .collect();
        match w.ui(
            "bookmark.import",
            json!({ "html": format!("<DL>{links}</DL>") }),
        ) {
            Ok(_) => {}
            Err(e) => {
                refused = Some(e.code);
                break;
            }
        }
    }
    assert_eq!(refused, Some(ErrorCode::Unavailable));
    assert!(w.state().bookmarks.encoded_len() <= emblem_domain::bookmarks::MAX_DOC_BYTES);
    for tree in bookmark_records(&w) {
        assert!(tree.encoded_len() <= emblem_domain::bookmarks::MAX_DOC_BYTES);
    }
    Ok(())
}

#[test]
fn suggest_includes_bookmarks() -> Res<()> {
    let mut w = World::new()?;
    let tab = page_tab(&mut w, "https://doc.rust-lang.org/book/", "The Rust Book")?;
    w.ui("bookmark.add", json!({}))?;
    // The page is open, bookmarked and in the history: it is shown once, as the open tab.
    let out = w.ui("field.suggest", json!({ "text": "rust book" }))?;
    assert_eq!(kinds(&out)?, ["openTab", "search"], "{out}");

    // Left for another page, it is bookmarked and visited: shown once, as the bookmark.
    visit_at(
        &mut w,
        tab,
        5_000,
        "https://elsewhere.example/",
        "Elsewhere",
    )?;
    assert!(
        w.state()
            .history
            .get(&url("https://doc.rust-lang.org/book/")?)
            .is_some()
    );
    let out = w.ui("field.suggest", json!({ "text": "rust book" }))?;
    assert_eq!(kinds(&out)?, ["bookmark", "search"], "{out}");
    assert_eq!(out[0]["url"], json!("https://doc.rust-lang.org/book/"));
    assert_eq!(out[0]["title"], json!("The Rust Book"));
    assert_eq!(out[1]["query"], json!("rust book"));

    // A bookmark that was never visited is offered too (a file's links are).
    w.ui(
        "bookmark.import",
        json!({ "html": r#"<DL><DT><A HREF="https://never-visited.example/guide">Field guide</A></DL>"# }),
    )?;
    let out = w.ui("field.suggest", json!({ "text": "field guide" }))?;
    assert_eq!(kinds(&out)?, ["bookmark", "search"], "{out}");
    assert_eq!(out[0]["url"], json!("https://never-visited.example/guide"));

    // A query: nothing written, no effect.
    let written = w.host.persisted.len();
    let applied = w.web.applied.len();
    w.ui("field.suggest", json!({ "text": "rust" }))?;
    assert_eq!(
        (w.host.persisted.len(), w.web.applied.len()),
        (written, applied)
    );
    Ok(())
}

#[test]
fn suggest_hides_history_from_a_script_outside_a_test_world() -> Res<()> {
    for (world_is_test, script_sees_it) in [(false, false), (true, true)] {
        let mut state = visited(&[("https://history-marker.example/page", "Marker visit")])?;
        state.world_is_test = world_is_test;
        let mut w = World::with_state(state)?;
        // The window sees it, whatever the world.
        let ui = w.ui("field.suggest", json!({ "text": "history-marker" }))?;
        assert_eq!(kinds(&ui)?, ["url", "url", "search"], "{ui}");
        // A script is told nothing of the person's history, except in a test world (R9): the
        // `history.*` commands are UI only and this is the one other door into the same list.
        let script = w.script("field.suggest", json!({ "text": "history-marker" }))?;
        if script_sees_it {
            assert_eq!(kinds(&script)?, ["url", "url", "search"], "{script}");
            assert_eq!(
                script[1]["url"],
                json!("https://history-marker.example/page")
            );
        } else {
            assert_eq!(kinds(&script)?, ["search"], "{script}");
            assert!(!script.to_string().contains("history-marker.example"));
            assert!(!script.to_string().contains("Marker visit"));
        }
    }
    Ok(())
}

/// Return goes to the site whose name starts with what is typed, but a private tab fills in nothing
/// from the history: the page is only offered, as before.
#[test]
fn suggest_puts_the_site_first_but_not_over_a_private_tab() -> Res<()> {
    let mut w = World::with_state(visited(&[("https://gemini.google.com/app", "Chat")])?)?;
    w.open(json!({ "url": "https://example.org/" }))?;
    let out = w.ui("field.suggest", json!({ "text": "gemini" }))?;
    assert_eq!(kinds(&out)?, ["url", "url", "search"], "{out}");
    assert_eq!(out[0]["url"], json!("https://gemini.google.com/"));
    assert_eq!(out[0]["inline"], json!(true));

    w.ui(
        "tab.new",
        json!({ "url": "https://secret.example/", "private": true }),
    )?;
    assert!(w.state().strip.selected_tab().is_some_and(|t| t.private));
    let out = w.ui("field.suggest", json!({ "text": "gemini" }))?;
    assert_eq!(kinds(&out)?, ["url", "search"], "{out}");
    assert_eq!(out[0]["url"], json!("https://gemini.google.com/app"));
    assert_eq!(out[0]["inline"], json!(false));
    Ok(())
}

#[test]
fn suggest_hides_bookmarks_from_a_script_outside_a_test_world() -> Res<()> {
    for (world_is_test, script_sees_it) in [(false, false), (true, true)] {
        let mut w = World::with_state(BrowserState {
            world_is_test,
            ..BrowserState::default()
        })?;
        w.ui(
            "bookmark.import",
            json!({ "html": r#"<DL><DT><A HREF="https://bookmark-marker.example/">Marker page</A></DL>"# }),
        )?;
        // The window sees it, whatever the world.
        let ui = w.ui("field.suggest", json!({ "text": "bookmark-marker" }))?;
        assert_eq!(kinds(&ui)?, ["url", "search"], "{ui}");
        assert_eq!(ui[0]["title"], json!("Marker page"));
        // A script is told nothing of the person's bookmarks, except in a test world (R9).
        let script = w.script("field.suggest", json!({ "text": "bookmark-marker" }))?;
        if script_sees_it {
            assert_eq!(kinds(&script)?, ["url", "search"], "{script}");
        } else {
            assert_eq!(kinds(&script)?, ["search"], "{script}");
            assert!(!script.to_string().contains("bookmark-marker.example"));
        }
    }
    Ok(())
}

#[test]
fn clear_history_keeps_bookmarks() -> Res<()> {
    let mut w = World::new()?;
    let a = page_tab(&mut w, "https://a.example/", "A")?;
    w.ui("bookmark.add", json!({}))?;
    let tree = w.state().bookmarks.clone();
    visit_at(&mut w, a, 5_000, "https://a.example/other", "Other")?;
    assert!(!w.state().history.is_empty());
    w.ui("history.clear", json!({ "range": "all" }))?;
    assert!(w.state().history.is_empty());
    assert_eq!(w.state().bookmarks, tree);
    // And what the host was told keeps the bookmarks as they were: no write of an empty tree.
    assert!(bookmark_records(&w).iter().all(|t| !t.is_empty()));
    Ok(())
}

// ---- the Settings page's command (P3 Task 8, F11, R6) -----------------------------------------

/// The settings records the host got, in order.
fn settings_records(w: &World) -> Vec<&Settings> {
    w.host
        .persisted
        .iter()
        .filter_map(|r| match r {
            Record::Settings(s) => Some(s),
            _ => None,
        })
        .collect()
}

/// The value at `path` (`shield`, `flags.bookmarks_bar`) in the state's settings, as JSON.
fn setting_at(w: &World, path: &str) -> Res<Value> {
    let json = serde_json::to_value(&w.state().settings)?;
    let found = path
        .split('.')
        .try_fold(&json, |at, part| at.get(part))
        .ok_or_else(|| format!("no `{path}` in the settings"))?;
    Ok(found.clone())
}

/// `settings.set` from the window.
fn set(w: &mut World, key: &str, value: Value) -> Result<Value, EngineError> {
    w.ui("settings.set", json!({ "key": key, "value": value }))
}

/// A world whose settings are `settings`, with a tab open.
fn world_with(settings: Settings) -> Res<World> {
    let mut w = World::with_state(BrowserState {
        settings,
        ..BrowserState::default()
    })?;
    w.open(json!({ "url": "https://a.example/" }))?;
    Ok(w)
}

#[test]
fn settings_set_validates_kind() -> Res<()> {
    use ErrorCode::BadParams;
    let mut w = World::new()?;
    w.open(json!({ "url": "https://a.example/" }))?;
    let host_list: Vec<String> = (0..3).map(|i| format!("h{i}.example")).collect();

    // (key, value, what it must do): a value of the wrong kind is `BadParams`, whichever kind
    // the field is, and nothing changes or is written.
    let refused: Vec<(&str, Value, ErrorCode)> = vec![
        // A switch takes a bool, and nothing that only looks like one.
        ("shield", json!("no"), BadParams),
        ("shield", json!(0), BadParams),
        ("shield", json!(null), BadParams),
        ("shield", json!(["x"]), BadParams),
        ("flags.bookmarks_bar", json!("true"), BadParams),
        ("script_socket", json!(1), BadParams),
        // A picker takes one of its listed values: not another word, not another case, not a
        // number.
        ("tabs_position", json!("bottom"), BadParams),
        ("tabs_position", json!("Left"), BadParams),
        ("tabs_position", json!(1), BadParams),
        ("space_motion", json!("spin"), BadParams),
        ("space_motion", json!("Slide"), BadParams),
        ("space_motion", json!(2), BadParams),
        ("search_engine", json!("yandex"), BadParams),
        ("search_engine", json!(true), BadParams),
        // A stepper takes a whole number of milliseconds inside its bounds.
        ("sleep_after_ms", json!("soon"), BadParams),
        ("sleep_after_ms", json!(-1), BadParams),
        ("sleep_after_ms", json!(1_800_000.5), BadParams),
        ("sleep_after_ms", json!(86_400_001_u64), BadParams),
        ("sleep_after_ms", json!(u64::MAX), BadParams),
        ("sleep_after_ms", json!(null), BadParams),
        ("pressure_warning_ms", json!(3_600_001_u64), BadParams),
        // A host set takes a list of host names.
        ("keep_awake_hosts", json!("a.example"), BadParams),
        ("keep_awake_hosts", json!(true), BadParams),
        ("keep_awake_hosts", json!([1]), BadParams),
        ("keep_awake_hosts", json!(["a b"]), BadParams),
        ("keep_awake_hosts", json!([""]), BadParams),
        ("keep_awake_hosts", json!(["https://a.example"]), BadParams),
        ("shield_paused_hosts", json!([null]), BadParams),
        ("popup_sites", json!({ "a.example": true }), BadParams),
        // A pop-up site is a plain host name too: no wildcard, no scheme or path, no IPv6
        // literal, no raw Unicode (the punycode form is the name).
        ("popup_sites", json!(["*"]), BadParams),
        ("popup_sites", json!(["*.example.com"]), BadParams),
        ("popup_sites", json!(["https://a.example/"]), BadParams),
        ("popup_sites", json!(["a.example/x"]), BadParams),
        ("popup_sites", json!(["[::1]"]), BadParams),
        ("popup_sites", json!(["b\u{fc}cher.de"]), BadParams),
        ("popup_sites", json!([""]), BadParams),
        // Keys that are no setting: a typo, the container, a flag without its prefix, a flag that
        // does not exist, an empty key.
        ("nope", json!(true), BadParams),
        ("flags", json!({ "bookmarks_bar": true }), BadParams),
        ("bookmarks_bar", json!(true), BadParams),
        ("flags.nope", json!(true), BadParams),
        ("flags.", json!(true), BadParams),
        ("", json!(true), BadParams),
    ];
    let before = w.state().settings.clone();
    let written = w.host.persisted.len();
    for (key, value, want) in refused {
        assert_eq!(
            code(set(&mut w, key, value.clone()))?,
            want,
            "{key} = {value}"
        );
    }
    // None of it did anything.
    assert_eq!(w.state().settings, before);
    assert_eq!(w.host.persisted.len(), written);
    // The params themselves are checked too: a missing value, a stray field.
    for params in [
        json!({ "key": "shield" }),
        json!({ "value": true }),
        json!({ "key": "shield", "value": true, "extra": 1 }),
        json!({}),
    ] {
        assert_eq!(code(w.ui("settings.set", params))?, BadParams);
    }

    // And a right value of each kind is taken, and saved as the whole settings.
    let accepted: Vec<(&str, Value)> = vec![
        ("shield", json!(false)),
        ("flags.bookmarks_bar", json!(true)),
        ("script_socket", json!(true)),
        // `left` is the default now, so the change that is saved is `top`.
        ("tabs_position", json!("top")),
        // `slide` is the default, so the changes that are saved are the others.
        ("space_motion", json!("follow")),
        ("space_motion", json!("none")),
        ("search_engine", json!("kagi")),
        ("sleep_after_ms", json!(1_800_000)),
        ("pressure_warning_ms", json!(600_000)),
        ("keep_awake_hosts", json!(host_list)),
        ("shield_paused_hosts", json!(["b.example"])),
        ("popup_sites", json!(["c.example"])),
    ];
    for (key, value) in accepted {
        set(&mut w, key, value.clone())?;
        assert_eq!(setting_at(&w, key)?, value, "{key}");
        let Some(Record::Settings(saved)) = w.host.persisted.last() else {
            return Err(format!("{key}: no settings record").into());
        };
        // The record is the whole new settings (the persistence the other commands use).
        assert_eq!(*saved, w.state().settings, "{key}");
    }
    // An entry that is not text says so, in words, and not with an empty quote.
    for entry in [json!(1), json!(null), json!(true), json!(["a.example"])] {
        let e = set(&mut w, "keep_awake_hosts", json!([entry])).unwrap_err();
        assert_eq!(e.code, BadParams, "{entry}");
        assert!(e.message.contains("must be text"), "{entry}: {}", e.message);
        assert!(!e.message.contains("``"), "{entry}: {}", e.message);
    }
    // What the pop-up list takes, pinned. A host is its registrable domain: a subdomain is the
    // site it belongs to, a name under a private suffix (`github.io`) is its own site, and an IP
    // address or `localhost` (or another name the suffix list does not know) is itself.
    for (typed, stored) in [
        ("WWW.Example.COM.", "example.com"),
        ("shop.bbc.co.uk", "bbc.co.uk"),
        ("intranet", "intranet"),
        ("Alice.GitHub.io", "alice.github.io"),
        ("www.alice.github.io", "alice.github.io"),
        ("192.168.0.1", "192.168.0.1"),
        ("localhost", "localhost"),
        ("xn--bcher-kva.de", "xn--bcher-kva.de"),
        ("www.xn--bcher-kva.de", "xn--bcher-kva.de"),
    ] {
        set(&mut w, "popup_sites", json!([typed]))?;
        assert_eq!(setting_at(&w, "popup_sites")?, json!([stored]), "{typed}");
    }
    // Task 8 carry-over (Task 17): a bare public suffix names no site a page is on (a page on
    // `a.com` is on the site `a.com`), so it would never match anything: it is refused, in the
    // words every other name that is no site gets, and nothing is written.
    let before = w.state().settings.clone();
    for typed in ["com", "COM.", "co.uk", "github.io", "GitHub.IO"] {
        let e = set(&mut w, "popup_sites", json!(["a.example", typed])).unwrap_err();
        assert_eq!(e.code, BadParams, "{typed}");
        assert!(
            e.message.ends_with("is not a site name"),
            "{typed}: {}",
            e.message
        );
    }
    assert_eq!(w.state().settings, before);
    // The bounds themselves are in.
    set(&mut w, "sleep_after_ms", json!(86_400_000_u64))?;
    set(&mut w, "pressure_warning_ms", json!(3_600_000_u64))?;
    set(&mut w, "pressure_warning_ms", json!(60_000))?;
    set(&mut w, "sleep_after_ms", json!(60_000))?;
    // Everything the person changed is still what they changed.
    assert_eq!(
        w.state().settings.tabs_position,
        emblem_blueprint::TabsPosition::Top
    );
    assert_eq!(w.state().settings.search_engine, SearchEngine::Kagi);
    Ok(())
}

#[test]
fn settings_set_script_surface_denied() -> Res<()> {
    // The settings are the person's: a script cannot change one, in a real world or a test
    // world, and neither can the engine's own wiring.
    for mut w in [World::new()?, World::test_world()?] {
        w.open(json!({ "url": "https://a.example/" }))?;
        let before = w.state().settings.clone();
        let written = w.host.persisted.len();
        let applied = w.web.applied.len();
        for (key, value) in [
            ("script_socket", json!(true)),
            ("shield", json!(false)),
            ("flags.bookmarks_bar", json!(true)),
            ("popup_sites", json!(["ads.example"])),
        ] {
            let params = json!({ "key": key, "value": value });
            assert_eq!(
                code(w.script("settings.set", params.clone()))?,
                ErrorCode::SurfaceDenied,
                "{key} from a script"
            );
            assert_eq!(
                code(w.internal("settings.set", params))?,
                ErrorCode::SurfaceDenied,
                "{key} from the wiring"
            );
        }
        assert_eq!(w.state().settings, before);
        assert_eq!(w.host.persisted.len(), written);
        assert_eq!(w.web.applied.len(), applied);
    }
    // It is on the window's surface, and only there.
    let registry = Registry::build(cmds::all())?;
    let spec = registry.get("settings.set").ok_or("no settings.set")?;
    assert!(spec.surfaces().contains(Surface::Ui));
    assert!(!spec.surfaces().contains(Surface::Script));
    assert!(!spec.surfaces().contains(Surface::Internal));
    Ok(())
}

#[test]
fn settings_set_refuses_unsafe_sleep_values() -> Res<()> {
    let mut w = World::new()?;
    w.open(json!({ "url": "https://a.example/" }))?;
    // Tabs never sleep sooner than a minute after their last use.
    for ms in [0_u64, 1, 59_999] {
        let e = set(&mut w, "sleep_after_ms", json!(ms)).unwrap_err();
        assert_eq!(e.code, ErrorCode::BadParams, "{ms}");
    }
    // The memory warning shortens the wait; it never makes it longer. Defaults are 15 min and
    // 5 min.
    let e = set(&mut w, "pressure_warning_ms", json!(1_800_000)).unwrap_err();
    assert_eq!(e.code, ErrorCode::BadParams);
    assert!(e.message.contains("longer"), "{}", e.message);
    // The other way round: a wait shorter than the warning that is already set.
    let e = set(&mut w, "sleep_after_ms", json!(120_000)).unwrap_err();
    assert_eq!(e.code, ErrorCode::BadParams);
    assert!(e.message.contains("longer"), "{}", e.message);
    // The warning itself has a floor too.
    assert_eq!(
        code(set(&mut w, "pressure_warning_ms", json!(59_999)))?,
        ErrorCode::BadParams
    );
    assert_eq!(w.state().settings, Settings::default());
    assert!(settings_records(&w).is_empty());

    // Equal is safe; lowering the warning first makes room to lower the wait.
    set(&mut w, "pressure_warning_ms", json!(900_000))?;
    set(&mut w, "pressure_warning_ms", json!(120_000))?;
    set(&mut w, "sleep_after_ms", json!(120_000))?;
    assert_eq!(w.state().settings.sleep_after_ms, 120_000);
    assert_eq!(w.state().settings.pressure_warning_ms, 120_000);

    // The wait is what the lifecycle reads: the new value is in force at the next tick.
    let mut w = World::new()?;
    w.open(json!({ "url": "https://a.example/" }))?;
    let b = w.open(json!({ "url": "https://b.example/", "background": true }))?;
    set(&mut w, "pressure_warning_ms", json!(120_000))?;
    set(&mut w, "sleep_after_ms", json!(300_000))?;
    w.clock.set(300_000 - 1);
    w.internal("tabs.tick", json!({}))?;
    assert_eq!(w.life(b)?, Life::Background, "too soon");
    w.clock.set(300_000);
    w.internal("tabs.tick", json!({}))?;
    assert_eq!(w.life(b)?, Life::Sleeping);
    Ok(())
}

#[test]
fn a_stored_value_that_breaks_a_rule_does_not_lock_the_page() -> Res<()> {
    // A hand-edited file: tabs sleeping after a second. Only a change that touches the sleep
    // times is judged by them, so the person can still change anything else, and fix these.
    let mut w = world_with(Settings {
        sleep_after_ms: 1_000,
        pressure_warning_ms: 5_000,
        ..Settings::default()
    })?;
    set(&mut w, "shield", json!(false))?;
    set(&mut w, "tabs_position", json!("top"))?;
    assert_eq!(
        code(set(&mut w, "pressure_warning_ms", json!(60_000)))?,
        ErrorCode::BadParams,
        "still longer than the wait"
    );
    set(&mut w, "sleep_after_ms", json!(900_000))?;
    set(&mut w, "pressure_warning_ms", json!(300_000))?;
    assert_eq!(w.state().settings.sleep_after_ms, 900_000);
    Ok(())
}

#[test]
fn not_yet_field_is_unavailable() -> Res<()> {
    let mut w = World::new()?;
    w.open(json!({ "url": "https://a.example/" }))?;
    let not_yet: Vec<&str> = Settings::every_field()
        .filter(|f| f.status == emblem_blueprint::Status::NotYet)
        .map(|f| f.key)
        .collect();
    assert!(!not_yet.is_empty());
    for key in not_yet {
        // Even a right value: the feature is not built.
        let e = set(&mut w, key, json!(true)).unwrap_err();
        assert_eq!(e.code, ErrorCode::Unavailable, "{key}");
        assert!(
            e.message.contains("not available yet"),
            "{key}: {}",
            e.message
        );
        // And so is a wrong one: "not available" is the answer, not a complaint about the value.
        assert_eq!(
            code(set(&mut w, key, json!("whatever")))?,
            ErrorCode::Unavailable,
            "{key}"
        );
        assert_eq!(setting_at(&w, key)?, json!(false), "{key} stayed off (R6)");
    }
    assert_eq!(w.state().settings, Settings::default());
    assert!(settings_records(&w).is_empty());
    // A flag that is built is a switch that works.
    set(&mut w, "flags.bookmarks_bar", json!(true))?;
    assert!(w.state().settings.flags.bookmarks_bar);
    Ok(())
}

#[test]
fn host_set_is_normalised_and_capped() -> Res<()> {
    let mut w = World::new()?;
    w.open(json!({ "url": "https://a.example/" }))?;
    let strs = |w: &World, key: &str| -> Res<Vec<String>> {
        Ok(serde_json::from_value(setting_at(w, key)?)?)
    };
    // The same normal form `shield.pause` makes: lower case, one trailing dot dropped, spaces
    // around trimmed; two spellings of a host are one entry.
    set(
        &mut w,
        "shield_paused_hosts",
        json!(["Example.COM.", " b.example ", "example.com", "localhost."]),
    )?;
    assert_eq!(
        strs(&w, "shield_paused_hosts")?,
        ["b.example", "example.com", "localhost"]
    );
    set(&mut w, "keep_awake_hosts", json!(["Meet.Example.com."]))?;
    assert_eq!(strs(&w, "keep_awake_hosts")?, ["meet.example.com"]);
    // A pop-up allow list holds registrable domains, as the ledger looks them up
    // (`popups::site_of`): a subdomain is the site it belongs to.
    set(
        &mut w,
        "popup_sites",
        json!(["WWW.Example.com.", "shop.bbc.co.uk"]),
    )?;
    assert_eq!(strs(&w, "popup_sites")?, ["bbc.co.uk", "example.com"]);
    // The same text `shield.pause` made of a host is the text this makes (one normal form).
    w.ui(
        "shield.pause",
        json!({ "host": "Paused.Example.", "paused": true }),
    )?;
    assert!(strs(&w, "shield_paused_hosts")?.contains(&"paused.example".to_owned()));
    set(&mut w, "shield_paused_hosts", json!(["Paused.Example."]))?;
    assert_eq!(strs(&w, "shield_paused_hosts")?, ["paused.example"]);
    // An empty list empties the set.
    set(&mut w, "keep_awake_hosts", json!([]))?;
    assert!(strs(&w, "keep_awake_hosts")?.is_empty());

    // A bad entry refuses the whole list, and says which one.
    let before = w.state().settings.clone();
    let e = set(
        &mut w,
        "keep_awake_hosts",
        json!(["good.example", "not a host"]),
    )
    .unwrap_err();
    assert_eq!(e.code, ErrorCode::BadParams);
    assert!(e.message.contains("not a host"), "{}", e.message);
    assert_eq!(w.state().settings, before);

    // At most 200: 200 are taken, 201 are not, however they are spelled.
    let many = |n: usize| -> Value {
        json!(
            (0..n)
                .map(|i| format!("site-{i}.example"))
                .collect::<Vec<_>>()
        )
    };
    set(&mut w, "keep_awake_hosts", many(200))?;
    assert_eq!(strs(&w, "keep_awake_hosts")?.len(), 200);
    let written = w.host.persisted.len();
    for key in ["keep_awake_hosts", "shield_paused_hosts", "popup_sites"] {
        let e = set(&mut w, key, many(201)).unwrap_err();
        assert_eq!(e.code, ErrorCode::BadParams, "{key}");
        assert!(e.message.contains("200"), "{}", e.message);
    }
    // 201 spellings of one host are still 201 entries: the list is cut before it is read.
    let doubled = json!(vec!["same.example"; 201]);
    assert_eq!(
        code(set(&mut w, "keep_awake_hosts", doubled))?,
        ErrorCode::BadParams
    );
    // A host over the DNS limit of 253 bytes is no host.
    let long = format!("{}.example", "a".repeat(250));
    assert_eq!(
        code(set(&mut w, "keep_awake_hosts", json!([long])))?,
        ErrorCode::BadParams
    );
    assert_eq!(
        strs(&w, "keep_awake_hosts")?.len(),
        200,
        "the 200 are still there"
    );
    assert_eq!(w.host.persisted.len(), written);
    Ok(())
}

#[test]
fn settings_set_applies_the_shield_it_changes() -> Res<()> {
    let mut w = World::new()?;
    w.open(json!({ "url": "https://a.example/" }))?;
    let installs = |w: &World| w.web.rules_installed;
    // The switch off removes the rules (WebKit holds the list until told otherwise); on installs
    // them again.
    set(&mut w, "shield", json!(false))?;
    assert_eq!(w.web.applied.last(), Some(&Effect::RemoveRules));
    assert_eq!(w.web.rules_removed, 1);
    let before = installs(&w);
    set(&mut w, "shield", json!(true))?;
    assert!(matches!(
        w.web.applied.last(),
        Some(Effect::InstallRules { .. })
    ));
    assert_eq!(installs(&w), before + 1);
    // A paused host is an "ignore the rest" rule in the list.
    set(&mut w, "shield_paused_hosts", json!(["Example.com."]))?;
    let (rules, _, _) = installed(&w)?;
    let last = rules.last().ok_or("no rules")?;
    assert_eq!(last["action"]["type"], json!("ignore-previous-rules"));
    // While the Shield is off, a paused host changes nothing in WebKit: still no rules.
    set(&mut w, "shield", json!(false))?;
    let removed = w.web.rules_removed;
    set(
        &mut w,
        "shield_paused_hosts",
        json!(["example.com", "b.example"]),
    )?;
    assert_eq!(w.web.applied.last(), Some(&Effect::RemoveRules));
    assert_eq!(w.web.rules_removed, removed + 1);
    // A setting that is not the Shield's leaves WebKit alone, and so does a value that is already
    // there.
    let applied = w.web.applied.len();
    set(&mut w, "tabs_position", json!("top"))?;
    set(&mut w, "search_engine", json!("google"))?;
    set(&mut w, "keep_awake_hosts", json!(["x.example"]))?;
    set(&mut w, "shield", json!(false))?;
    assert_eq!(w.web.applied.len(), applied);
    Ok(())
}

#[test]
fn script_socket_change_is_saved_and_has_no_live_effect() -> Res<()> {
    // R9: the socket is read once, at launch. The switch saves the choice for the next launch; it
    // opens nothing and asks nothing of the web engine now.
    let mut w = World::new()?;
    w.open(json!({ "url": "https://a.example/" }))?;
    let applied = w.web.applied.len();
    set(&mut w, "script_socket", json!(true))?;
    assert!(w.state().settings.script_socket);
    assert_eq!(w.web.applied.len(), applied);
    let Some(Record::Settings(saved)) = w.host.persisted.last() else {
        return Err("no settings record".into());
    };
    assert!(saved.script_socket);
    set(&mut w, "script_socket", json!(false))?;
    assert!(!w.state().settings.script_socket);
    // The field says so (the page reads this).
    assert!(Settings::field("script_socket").is_some_and(|f| f.needs_restart));
    Ok(())
}

#[test]
fn settings_set_changes_nothing_when_the_value_is_already_there() -> Res<()> {
    let mut w = World::new()?;
    w.open(json!({ "url": "https://a.example/" }))?;
    let written = w.host.persisted.len();
    set(&mut w, "shield", json!(true))?;
    set(&mut w, "tabs_position", json!("left"))?;
    set(&mut w, "keep_awake_hosts", json!([]))?;
    assert_eq!(
        w.host.persisted.len(),
        written,
        "an unchanged value writes nothing"
    );
    set(&mut w, "tabs_position", json!("top"))?;
    assert_eq!(w.host.persisted.len(), written + 1);
    set(&mut w, "tabs_position", json!("top"))?;
    assert_eq!(w.host.persisted.len(), written + 1);
    Ok(())
}

#[test]
fn settings_are_global_a_private_tab_changes_no_rule() -> Res<()> {
    // The settings do not depend on the tab in front: from a private tab the switches work as
    // from any other, and are saved like any other change (`Record::Settings`).
    let mut w = World::new()?;
    w.open(json!({ "url": "https://a.example/" }))?;
    let p = w.open(json!({ "url": "https://p.example/", "private": true }))?;
    assert_eq!(w.selected(), Some(p));
    set(&mut w, "tabs_position", json!("top"))?;
    set(&mut w, "keep_awake_hosts", json!(["typed.example"]))?;
    assert_eq!(settings_records(&w).len(), 2);
    assert_eq!(settings_records(&w)[1], &w.state().settings);
    // What the person typed is saved; nothing about the private tab is.
    let json = serde_json::to_string(&w.state().settings)?;
    assert!(!json.contains("p.example"), "{json}");
    Ok(())
}

#[test]
fn every_available_field_can_be_set_and_read_back() -> Res<()> {
    // The schema and the struct agree: for each field the page shows, a right value of its kind
    // is taken and is the value in the settings afterwards. A field added with the wrong kind (or
    // a flag with no `Flags` member behind its entry) fails here.
    use emblem_blueprint::{FieldKind, Status};
    let mut seen = [false; 4];
    for f in Settings::every_field().filter(|f| f.status == Status::Available) {
        let mut w = World::new()?;
        w.open(json!({ "url": "https://a.example/" }))?;
        let now = setting_at(&w, f.key)?;
        let kind_index = match f.kind {
            FieldKind::Bool => 0,
            FieldKind::Choice(_) => 1,
            FieldKind::Duration { .. } => 2,
            FieldKind::HostSet => 3,
        };
        seen[kind_index] = true;
        let want = match f.kind {
            FieldKind::Bool => json!(!now.as_bool().ok_or(f.key)?),
            FieldKind::Choice(options) => {
                let other = options.iter().find(|(v, _)| json!(v) != now).ok_or(f.key)?;
                json!(other.0)
            }
            FieldKind::Duration {
                min_ms,
                max_ms,
                step_ms,
            } => {
                let ms = now.as_u64().ok_or(f.key)?;
                json!(if ms + step_ms <= max_ms {
                    ms + step_ms
                } else {
                    (ms - step_ms).max(min_ms)
                })
            }
            FieldKind::HostSet => json!(["one.example", "two.example"]),
        };
        set(&mut w, f.key, want.clone())?;
        assert_eq!(setting_at(&w, f.key)?, want, "{}", f.key);
        // And only that field moved.
        let mut expected = serde_json::to_value(Settings::default())?;
        let mut at = &mut expected;
        for part in f.key.split('.') {
            at = at.get_mut(part).ok_or(f.key)?;
        }
        *at = want;
        assert_eq!(
            serde_json::to_value(&w.state().settings)?,
            expected,
            "{}",
            f.key
        );
    }
    // Each kind of control was tried, so the loop was not an empty one.
    assert_eq!(seen, [true; 4]);
    Ok(())
}

// ---- find on page (P3 Task 9) ------------------------------------------------------------------

fn find_query(text: &str) -> Res<FindQuery> {
    FindQuery::parse(text)?.ok_or_else(|| "an empty query".into())
}

/// `page.find` params for `tab`: a plain search, case does not matter, any part of a word.
fn find_params(tab: TabId, query: &str, step: &str) -> Value {
    json!({ "id": tab.0, "query": query, "case": false, "word": false, "step": step })
}

/// A call from a script, or from the window.
fn from(script: bool) -> Call {
    if script { Call::script() } else { Call::ui() }
}

fn find_effects(w: &World) -> usize {
    w.count(|e| matches!(e, Effect::Find { .. } | Effect::FindEnd { .. }))
}

#[test]
fn find_asks_the_page_and_answers_index_total_capped() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let reply = w.pending(
        "page.find",
        json!({ "id": a.0, "query": "needle", "case": true, "word": true, "step": "next" }),
        Call::script(),
    )?;
    let n = w.web.applied.len();
    assert_eq!(
        w.web.applied.get(n - 2..),
        Some(
            &[
                Effect::Find {
                    tab: a,
                    query: find_query("needle")?,
                    case: true,
                    word: true,
                    step: FindStep::Next,
                    reply
                },
                Effect::Timer {
                    after_ms: 5_000,
                    reply
                },
            ][..]
        )
    );
    w.web_event(WebEvent::FindResult {
        reply,
        value: Ok(FindStatus {
            index: 3,
            total: 17,
            capped: false,
        }),
    })?;
    assert_eq!(
        w.answers(reply),
        [&Ok(json!({ "index": 3, "total": 17, "capped": false }))]
    );
    // The timer comes later and finds nothing waiting: the first answer won.
    w.web_event(WebEvent::TimerFired { reply })?;
    assert_eq!(w.answers(reply).len(), 1);

    // The window may ask too; `case`, `word` and `step` have their defaults.
    let reply = w.pending("page.find", json!({ "id": a.0, "query": "x" }), Call::ui())?;
    assert!(w.web.applied.contains(&Effect::Find {
        tab: a,
        query: find_query("x")?,
        case: false,
        word: false,
        step: FindStep::Start,
        reply
    }));
    // The page's own failure is a web engine error.
    w.web_event(WebEvent::FindResult {
        reply,
        value: Err("TypeError".to_owned()),
    })?;
    let [Err(e)] = w.answers(reply)[..] else {
        return Err("expected one error".into());
    };
    assert_eq!(e.code, ErrorCode::WebEngine);
    // A query is normalised before it is sent (one space for a run of white space).
    let reply = w.pending(
        "page.find",
        find_params(a, "two   words", "start"),
        Call::script(),
    )?;
    assert!(w.web.applied.iter().any(|e| matches!(
        e,
        Effect::Find { query, reply: r, .. } if *r == reply && query.as_str() == "two words"
    )));
    Ok(())
}

#[test]
fn find_times_out() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let reply = w.pending("page.find", find_params(a, "x", "start"), Call::ui())?;
    w.web_event(WebEvent::TimerFired { reply })?;
    let [Err(e)] = w.answers(reply)[..] else {
        return Err("expected one error".into());
    };
    assert_eq!(e.code, ErrorCode::Timeout);
    // The page answers too late: ignored.
    w.web_event(WebEvent::FindResult {
        reply,
        value: Ok(FindStatus::NONE),
    })?;
    assert_eq!(w.answers(reply).len(), 1);
    Ok(())
}

#[test]
fn find_on_internal_tab_unavailable() -> Res<()> {
    let mut w = World::new()?;
    w.open(json!({ "url": "https://a.example/" }))?;
    let h = open_page(&mut w, "history")?;
    assert_eq!(w.life(h)?, Life::Internal);
    let before = w.web.applied.len();
    for script in [false, true] {
        for (id, params) in [
            ("page.find", find_params(h, "x", "start")),
            ("page.findEnd", json!({ "id": h.0 })),
        ] {
            let got = w.exec(id, params, from(script));
            assert_eq!(code(got)?, ErrorCode::Unavailable, "{id}");
        }
    }
    // Nothing was sent to the web engine, and no wait was left open.
    assert_eq!(w.web.applied.len(), before);
    Ok(())
}

/// `page.find` and `page.findEnd` on a tab with no view answer `Unavailable` at once.
fn assert_unavailable_find(w: &mut World, tab: TabId) -> Res<()> {
    for (id, params) in [
        ("page.find", find_params(tab, "x", "start")),
        ("page.findEnd", json!({ "id": tab.0 })),
    ] {
        for script in [false, true] {
            assert_eq!(
                code(w.exec(id, params.clone(), from(script)))?,
                ErrorCode::Unavailable,
                "{id} {tab:?}"
            );
        }
    }
    Ok(())
}

#[test]
fn find_on_sleeping_tab_unavailable() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let b = w.open(json!({ "url": "https://b.example/", "background": true }))?;
    let c = w.open(json!({ "url": "https://c.example/", "background": true }))?;
    w.crash(c)?;
    w.clock.set(SLEEP_AFTER);
    w.internal("tabs.tick", json!({}))?;
    assert_eq!(w.life(b)?, Life::Sleeping);
    assert_eq!(
        w.life(c)?,
        Life::Crashed {
            auto_reloaded: false
        }
    );
    let applied = w.web.applied.len();
    for tab in [b, c] {
        assert_unavailable_find(&mut w, tab)?;
    }
    // A restored tab that was never opened is a record: no view either.
    let mut r = World::new()?;
    let urls = pages(2);
    r.restore(&unpinned(&urls), Some(0))?;
    assert_eq!(r.life(TabId(2))?, Life::Record);
    assert_unavailable_find(&mut r, TabId(2))?;
    assert_eq!(find_effects(&r), 0);
    assert_eq!(w.web.applied.len(), applied);
    // A tab that does not exist is not found; the tab with a view works.
    assert_eq!(
        code(w.script("page.find", find_params(TabId(99), "x", "start")))?,
        ErrorCode::NotFound
    );
    w.pending("page.find", find_params(a, "x", "start"), Call::script())?;
    Ok(())
}

#[test]
fn find_query_too_long_refused() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let long = "needle ".repeat(40);
    assert!(long.chars().count() > 200);
    for script in [false, true] {
        let err = w
            .exec("page.find", find_params(a, &long, "start"), from(script))
            .err()
            .ok_or("a long query was taken")?;
        assert_eq!(err.code, ErrorCode::BadParams);
        // R4: no word of the query in the error.
        assert!(!err.message.contains("needle"), "{}", err.message);
    }
    assert_eq!(find_effects(&w), 0);
    // 200 characters is the longest (counted as characters, not bytes).
    let edge: String = "\u{e9}".repeat(200);
    w.pending("page.find", find_params(a, &edge, "start"), Call::ui())?;
    let over: String = "\u{e9}".repeat(201);
    assert_eq!(
        code(w.ui("page.find", find_params(a, &over, "start")))?,
        ErrorCode::BadParams
    );
    // A step that is not one, and a missing query, are refused too.
    assert_eq!(
        code(w.ui("page.find", find_params(a, "x", "first")))?,
        ErrorCode::BadParams
    );
    assert_eq!(
        code(w.ui("page.find", json!({ "id": a.0 })))?,
        ErrorCode::BadParams
    );
    Ok(())
}

#[test]
fn find_end_clears() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    // `page.findEnd` answers at once and asks the page to drop its highlights.
    let out = w.ui("page.findEnd", json!({ "id": a.0 }))?;
    assert_eq!(out, Value::Null);
    assert_eq!(w.web.applied.last(), Some(&Effect::FindEnd { tab: a }));
    // An empty query is the same thing: no search, no wait, no timer; the answer is "nothing".
    let before = w.web.applied.len();
    let out = w.ui("page.find", find_params(a, "", "start"))?;
    assert_eq!(out, json!({ "index": 0, "total": 0, "capped": false }));
    assert_eq!(w.web.applied[before..], [Effect::FindEnd { tab: a }]);
    // A query that is only control characters is empty too.
    let out = w.script("page.find", find_params(a, "\u{1}", "next"))?;
    assert_eq!(out, json!({ "index": 0, "total": 0, "capped": false }));
    // A script may end a search too, and a tab that does not exist is not found.
    w.script("page.findEnd", json!({ "id": a.0 }))?;
    assert_eq!(
        code(w.script("page.findEnd", json!({ "id": 99 })))?,
        ErrorCode::NotFound
    );
    // A wait on the search that was open is not touched by it (it has its own answer).
    let reply = w.pending("page.find", find_params(a, "x", "start"), Call::ui())?;
    w.ui("page.findEnd", json!({ "id": a.0 }))?;
    assert!(w.answers(reply).is_empty());
    Ok(())
}

#[test]
fn find_script_hidden_for_private_tab_on_real_world() -> Res<()> {
    for (world_is_test, allowed) in [(false, false), (true, true)] {
        let mut w = World::with_state(BrowserState {
            world_is_test,
            ..BrowserState::default()
        })?;
        let p = w.open(json!({ "url": "https://p.example/", "private": true }))?;
        let find = w.pending("page.find", find_params(p, "x", "start"), Call::script());
        let end = w.exec("page.findEnd", json!({ "id": p.0 }), Call::script());
        if allowed {
            find?;
            end?;
        } else {
            // R4: the script surface cannot search a private page, and is not told it exists.
            for r in [find.map(drop), end.map(drop)] {
                assert_eq!(r.err().map(|e| e.code), Some(ErrorCode::NotFound));
            }
            assert_eq!(find_effects(&w), 0);
        }
        // The window searches a private tab as any other (find works normally there).
        let reply = w.pending("page.find", find_params(p, "x", "start"), Call::ui())?;
        assert!(w.web.applied.iter().any(|e| matches!(
            e,
            Effect::Find { tab, reply: r, .. } if *tab == p && *r == reply
        )));
    }
    Ok(())
}

#[test]
fn find_wait_fails_when_the_tab_closes_navigates_or_crashes() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let b = w.open(json!({ "url": "https://b.example/", "background": true }))?;
    let first_code = |w: &World, reply| {
        w.answers(reply)
            .first()
            .and_then(|r| r.as_ref().err().map(|e| e.code))
    };

    // The tab closes.
    let closing = w.pending("page.find", find_params(b, "x", "start"), Call::ui())?;
    w.ui("tab.close", json!({ "id": b.0 }))?;
    assert_eq!(first_code(&w, closing), Some(ErrorCode::NotFound));

    // The page navigates (it commits another page): what it would have answered is about the
    // page that went.
    let navigating = w.pending("page.find", find_params(a, "x", "start"), Call::ui())?;
    w.web_event(WebEvent::Committed {
        tab: a,
        url: url("https://a.example/next")?,
    })?;
    assert_eq!(first_code(&w, navigating), Some(ErrorCode::Unavailable));
    // The answer of the page that went comes late: ignored.
    w.web_event(WebEvent::FindResult {
        reply: navigating,
        value: Ok(FindStatus::NONE),
    })?;
    assert_eq!(w.answers(navigating).len(), 1);

    // The page crashes.
    let crashing = w.pending("page.find", find_params(a, "x", "start"), Call::ui())?;
    w.web_event(WebEvent::ContentCrashed { tab: a })?;
    assert_eq!(first_code(&w, crashing), Some(ErrorCode::WebEngine));
    Ok(())
}

#[test]
fn find_wait_fails_when_the_tab_becomes_an_internal_page() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let reply = w.pending("page.find", find_params(a, "x", "start"), Call::ui())?;
    w.ui(
        "tab.navigate",
        json!({ "id": a.0, "url": "emblem://history" }),
    )?;
    assert_eq!(w.life(a)?, Life::Internal);
    assert_eq!(
        w.answers(reply)
            .first()
            .and_then(|r| r.as_ref().err().map(|e| e.code)),
        Some(ErrorCode::Unavailable)
    );
    Ok(())
}

#[test]
fn find_commands_are_for_the_window_and_scripts_only() -> Res<()> {
    let registry = Registry::build(cmds::all())?;
    for id in ["page.find", "page.findEnd"] {
        let spec = registry.get(id).ok_or(id)?;
        assert!(spec.surfaces().contains(Surface::Ui), "{id}");
        assert!(spec.surfaces().contains(Surface::Script), "{id}");
        assert!(!spec.surfaces().contains(Surface::Internal), "{id}");
    }
    // A search leaves no event behind: nothing of it can reach the store or the state.
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let (before, rev) = (w.host.persisted.len(), w.state().history_rev);
    w.pending("page.find", find_params(a, "secret", "start"), Call::ui())?;
    w.ui("page.findEnd", json!({ "id": a.0 }))?;
    assert_eq!(w.host.persisted.len(), before);
    assert_eq!(w.state().history_rev, rev);
    Ok(())
}

// ---- the Tabs menu's commands: duplicate, copy address, copy clean link, close others ----------

/// The text the last effect asked to put on the clipboard.
fn copied(w: &World) -> Option<String> {
    match w.web.applied.last() {
        Some(Effect::CopyText { text }) => Some(text.as_str().to_owned()),
        _ => None,
    }
}

#[test]
fn duplicate_opens_the_same_page_in_a_new_tab_beside_it() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/page?x=1#top" }))?;
    let b = w.open(json!({ "url": "https://b.example/" }))?;
    w.ui("tab.select", json!({ "id": a.0 }))?;
    let out = w.ui("tab.duplicate", json!({}))?;
    let copy: TabId = serde_json::from_value(out["id"].clone())?;
    // Beside the page it copies, selected, with a view of its own at the same address.
    assert_eq!(w.ids(), [a.0, copy.0, b.0]);
    assert_eq!(w.selected(), Some(copy));
    assert_eq!(
        w.tab(copy)?.url.as_ref().map(SiteUrl::as_str),
        Some("https://a.example/page?x=1#top")
    );
    assert!(!w.tab(copy)?.private && !w.tab(copy)?.pinned);
    assert_eq!(
        w.web.applied.iter().rev().find(|e| is_create(e)),
        Some(&Effect::CreateView {
            tab: copy,
            url: Some(url("https://a.example/page?x=1#top")?),
            private: false,
            share_store_with: None,
            store: StoreKey::World
        })
    );
    // A named tab that is not the selected one: the copy still goes beside the named one.
    let out = w.ui("tab.duplicate", json!({ "id": b.0 }))?;
    let second: TabId = serde_json::from_value(out["id"].clone())?;
    assert_eq!(w.ids(), [a.0, copy.0, b.0, second.0]);
    Ok(())
}

#[test]
fn duplicating_a_private_tab_makes_a_private_tab_on_the_same_store() -> Res<()> {
    let mut w = World::new()?;
    let p = w.open(json!({ "url": "https://a.example/", "private": true }))?;
    let out = w.ui("tab.duplicate", json!({}))?;
    let copy: TabId = serde_json::from_value(out["id"].clone())?;
    assert!(w.tab(copy)?.private);
    assert_eq!(
        w.web.applied.iter().rev().find(|e| is_create(e)),
        Some(&Effect::CreateView {
            tab: copy,
            url: Some(url("https://a.example/")?),
            private: true,
            // A sign-in in the private tab is still there in its copy (inv #9); the world's own
            // store is never used for a private tab (R4).
            share_store_with: Some(p),
            store: StoreKey::World
        })
    );
    Ok(())
}

#[test]
fn a_tab_with_no_page_of_its_own_is_not_duplicated() -> Res<()> {
    let mut w = World::new()?;
    let blank = w.open(json!({}))?;
    assert_eq!(
        code(w.ui("tab.duplicate", json!({})))?,
        ErrorCode::Unavailable
    );
    w.ui("page.open", json!({ "page": "history" }))?;
    assert_eq!(
        code(w.ui("tab.duplicate", json!({})))?,
        ErrorCode::Unavailable
    );
    // Nothing was opened, and a tab that is not there is not found.
    assert_eq!(w.ids().len(), 2);
    assert_eq!(
        code(w.ui("tab.duplicate", json!({ "id": 99 })))?,
        ErrorCode::NotFound
    );
    assert!(w.tab(blank).is_ok());
    // A script cannot duplicate: the window's key does.
    assert_eq!(
        code(w.script("tab.duplicate", json!({})))?,
        ErrorCode::SurfaceDenied
    );
    Ok(())
}

#[test]
fn copy_address_puts_the_address_without_credentials_on_the_clipboard() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/p?q=1&gclid=zz#frag" }))?;
    // `tab.new` took the click id off (as every typed address does).
    w.ui("tab.copyAddress", json!({}))?;
    assert_eq!(copied(&w).as_deref(), Some("https://a.example/p?q=1#frag"));
    // A page that navigated itself to an address with a click id and a name: the address is shown
    // and copied as it is, without the name and password.
    w.web_event(WebEvent::Committed {
        tab: a,
        url: url("https://user:secret@a.example/p?q=1&gclid=zz")?,
    })?;
    w.ui("tab.copyAddress", json!({}))?;
    assert_eq!(
        copied(&w).as_deref(),
        Some("https://a.example/p?q=1&gclid=zz")
    );
    Ok(())
}

#[test]
fn copy_clean_link_takes_the_click_ids_off_too() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    w.web_event(WebEvent::Committed {
        tab: a,
        url: url("https://user:secret@a.example/p?q=1&gclid=zz&fbclid=yy#f")?,
    })?;
    w.ui("tab.copyCleanLink", json!({}))?;
    assert_eq!(copied(&w).as_deref(), Some("https://a.example/p?q=1#f"));
    Ok(())
}

#[test]
fn copying_needs_a_page_with_an_address() -> Res<()> {
    let mut w = World::new()?;
    w.open(json!({}))?;
    for id in ["tab.copyAddress", "tab.copyCleanLink"] {
        assert_eq!(code(w.ui(id, json!({})))?, ErrorCode::Unavailable, "{id}");
        assert_eq!(
            code(w.ui(id, json!({ "id": 99 })))?,
            ErrorCode::NotFound,
            "{id}"
        );
        assert_eq!(
            code(w.script(id, json!({})))?,
            ErrorCode::SurfaceDenied,
            "{id}"
        );
    }
    w.ui("page.open", json!({ "page": "settings" }))?;
    assert_eq!(
        code(w.ui("tab.copyAddress", json!({})))?,
        ErrorCode::Unavailable
    );
    // Nothing reached the clipboard.
    assert!(
        !w.web
            .applied
            .iter()
            .any(|e| matches!(e, Effect::CopyText { .. }))
    );
    Ok(())
}

#[test]
fn copying_the_address_of_a_private_tab_is_allowed_and_nothing_is_written_down() -> Res<()> {
    // The person asked for the copy of the page they are looking at: allowed, as in Search. What R4
    // protects is the disk and the logs: no record is written, and the effect shows no address.
    let mut w = World::new()?;
    w.open(json!({ "url": "https://private.example/inbox?id=7", "private": true }))?;
    let written = w.host.persisted.len();
    w.ui("tab.copyAddress", json!({}))?;
    assert_eq!(
        copied(&w).as_deref(),
        Some("https://private.example/inbox?id=7")
    );
    w.ui("tab.copyCleanLink", json!({}))?;
    assert_eq!(
        copied(&w).as_deref(),
        Some("https://private.example/inbox?id=7")
    );
    assert_eq!(w.host.persisted.len(), written);
    let shown = format!("{:?}", w.web.applied.last());
    assert!(!shown.contains("private.example"), "{shown}");
    Ok(())
}

#[test]
fn what_is_copied_never_shows_in_a_debug_line() {
    let effect = Effect::CopyText {
        text: "https://private.example/secret?token=abc".into(),
    };
    let shown = format!("{effect:?}");
    assert!(
        !shown.contains("private.example") && !shown.contains("token"),
        "{shown}"
    );
}

#[test]
fn close_others_keeps_the_pins_and_the_chosen_tab() -> Res<()> {
    let mut w = World::new()?;
    let urls = pages(5);
    // Tab 1 is pinned; tab 3 is selected.
    w.restore(
        &[
            (&urls[0], true),
            (&urls[1], false),
            (&urls[2], false),
            (&urls[3], false),
            (&urls[4], false),
        ],
        Some(2),
    )?;
    let out = w.ui("tab.closeOthers", json!({}))?;
    assert_eq!(out, json!({ "closed": 3, "lost": 0 }));
    assert_eq!(w.ids(), [1, 3]);
    assert_eq!(w.selected(), Some(TabId(3)));
    assert!(w.tab(TabId(1))?.pinned);
    // Closed tabs come back, one ⇧⌘T at a time (that is why nothing asks first).
    assert_eq!(w.state().strip.closed.len(), 3);
    w.ui("tab.reopen", json!({}))?;
    assert_eq!(w.ids().len(), 3);
    Ok(())
}

#[test]
fn close_others_of_a_tab_that_is_not_selected_selects_it_first() -> Res<()> {
    let mut w = World::new()?;
    let urls = pages(4);
    w.restore(&unpinned(&urls), Some(3))?;
    w.ui("tab.closeOthers", json!({ "id": 2 }))?;
    assert_eq!(w.ids(), [2]);
    // The chosen tab is the selected one and holds the only view (R1: `views_agree` ran too).
    assert_eq!(w.selected(), Some(TabId(2)));
    assert_eq!(w.with_view(), [TabId(2)]);
    Ok(())
}

#[test]
fn close_others_follows_the_rules_of_close_for_private_tabs() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let p = w.open(json!({ "url": "https://p.example/", "private": true }))?;
    let b = w.open(json!({ "url": "https://b.example/" }))?;
    w.ui("tab.select", json!({ "id": b.0 }))?;
    w.ui("tab.closeOthers", json!({}))?;
    assert_eq!(w.ids(), [b.0]);
    // The private tab is gone for good; the other one can be reopened.
    assert_eq!(w.state().strip.closed.len(), 1);
    assert_eq!(w.state().strip.closed.last().map(|c| c.tab.id), Some(a));
    assert!(w.state().strip.get(p).is_none());
    Ok(())
}

#[test]
fn close_others_counts_what_the_reopen_list_cannot_bring_back() -> Res<()> {
    // The list holds the last 20: of 20 closed tabs none is lost, of 21 one is.
    for (others, lost) in [(19, 0), (20, 0), (21, 1), (29, 9)] {
        let mut w = World::new()?;
        let urls = pages(others + 1);
        w.restore(&unpinned(&urls), Some(0))?;
        let out = w.ui("tab.closeOthers", json!({}))?;
        assert_eq!(out, json!({ "closed": others, "lost": lost }), "{others}");
        assert_eq!(w.state().strip.closed.len(), others.min(20), "{others}");
    }
    // A private tab is never on the list: it counts as lost however few tabs there are.
    let mut w = World::new()?;
    let keep = w.open(json!({ "url": "https://a.example/" }))?;
    w.open(json!({ "url": "https://b.example/" }))?;
    w.open(json!({ "url": "https://p1.example/", "private": true }))?;
    w.open(json!({ "url": "https://p2.example/", "private": true }))?;
    w.ui("tab.select", json!({ "id": keep.0 }))?;
    let out = w.ui("tab.closeOthers", json!({}))?;
    assert_eq!(out, json!({ "closed": 3, "lost": 2 }));
    assert_eq!(w.state().strip.closed.len(), 1);
    Ok(())
}

#[test]
fn close_others_has_nothing_to_do_alone_or_with_only_pins_left() -> Res<()> {
    let mut w = World::new()?;
    let urls = pages(2);
    w.restore(&[(&urls[0], true), (&urls[1], false)], Some(1))?;
    assert_eq!(
        code(w.ui("tab.closeOthers", json!({})))?,
        ErrorCode::Unavailable
    );
    assert_eq!(w.ids(), [1, 2]);
    assert_eq!(
        code(w.ui("tab.closeOthers", json!({ "id": 9 })))?,
        ErrorCode::NotFound
    );
    assert_eq!(
        code(w.script("tab.closeOthers", json!({})))?,
        ErrorCode::SurfaceDenied
    );
    Ok(())
}

// ---- page zoom (page.zoom, and the level a page gets when it commits) --------------------------

/// The `SetPageZoom` effects the web engine got for `tab`, as thousandths, in order.
fn zoom_effects(w: &World, tab: TabId) -> Vec<u16> {
    w.web
        .applied
        .iter()
        .filter_map(|e| match e {
            Effect::SetPageZoom { tab: t, permille } if *t == tab => Some(*permille),
            _ => None,
        })
        .collect()
}

fn zoom(w: &mut World, step: &str) -> Res<Value> {
    Ok(w.ui("page.zoom", json!({ "step": step }))?)
}

#[test]
fn zoom_steps_a_tenth_at_a_time_inside_thirty_and_five_hundred_percent() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    assert_eq!(zoom(&mut w, "in")?, json!({ "percent": 110 }));
    assert_eq!(zoom(&mut w, "in")?, json!({ "percent": 121 }));
    assert_eq!(zoom(&mut w, "out")?, json!({ "percent": 110 }));
    assert_eq!(zoom_effects(&w, a), [1100, 1210, 1100]);
    assert_eq!(w.state().zoom.of_tab(a), 1100);
    assert_eq!(zoom(&mut w, "reset")?, json!({ "percent": 100 }));
    assert_eq!(w.state().zoom.of_tab(a), 1000);
    assert_eq!(zoom_effects(&w, a).last(), Some(&1000));
    // The ends hold, and a press at an end asks nothing of the page.
    for _ in 0..60 {
        zoom(&mut w, "in")?;
    }
    assert_eq!(zoom(&mut w, "in")?, json!({ "percent": 500 }));
    let asked = zoom_effects(&w, a).len();
    zoom(&mut w, "in")?;
    assert_eq!(zoom_effects(&w, a).len(), asked);
    for _ in 0..60 {
        zoom(&mut w, "out")?;
    }
    assert_eq!(zoom(&mut w, "out")?, json!({ "percent": 30 }));
    Ok(())
}

#[test]
fn a_zoomed_site_is_remembered_for_its_other_tabs_and_pages() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    zoom(&mut w, "in")?;
    assert_eq!(w.state().zoom.of_site("a.example"), 1100);
    // Another tab commits a page on the site: its view is given the site's level.
    let b = w.open(json!({ "url": "https://a.example/other" }))?;
    w.web_event(WebEvent::Committed {
        tab: b,
        url: url("https://a.example/other")?,
    })?;
    assert_eq!(zoom_effects(&w, b), [1100]);
    assert_eq!(w.state().zoom.of_tab(b), 1100);
    // A tab on a site nobody zoomed is left alone: nothing is sent, nothing kept.
    let c = w.open(json!({ "url": "https://c.example/" }))?;
    w.web_event(WebEvent::Committed {
        tab: c,
        url: url("https://c.example/")?,
    })?;
    assert!(zoom_effects(&w, c).is_empty());
    assert_eq!(w.state().zoom.of_tab(c), 1000);
    // The zoomed tab goes to a site at actual size: the view is put back to it.
    w.web_event(WebEvent::Committed {
        tab: a,
        url: url("https://c.example/next")?,
    })?;
    assert_eq!(zoom_effects(&w, a).last(), Some(&1000));
    assert_eq!(w.state().zoom.of_tab(a), 1000);
    // And back on the zoomed site it is zoomed again.
    w.web_event(WebEvent::Committed {
        tab: a,
        url: url("https://a.example/back")?,
    })?;
    assert_eq!(zoom_effects(&w, a).last(), Some(&1100));
    assert_eq!(w.state().zoom.of_tab(a), 1100);
    Ok(())
}

#[test]
fn every_view_a_tab_gets_is_given_the_level_it_belongs_at() -> Res<()> {
    // A web view is made at actual size, so each path that makes one (a new tab, a copy, a tab
    // that slept and woke, a closed tab brought back, a crashed page loaded again) follows it
    // with the tab's level, and the state says what the view shows.
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    zoom(&mut w, "in")?; // a.example is at 110 %
    // A new tab on the site.
    let b = w.open(json!({ "url": "https://a.example/new" }))?;
    assert_eq!(zoom_effects(&w, b), [1100]);
    assert_eq!(w.state().zoom.of_tab(b), 1100);
    // A copy of a tab.
    let out = w.ui("tab.duplicate", json!({ "id": a.0 }))?;
    let copy: TabId = serde_json::from_value(out["id"].clone())?;
    assert_eq!(zoom_effects(&w, copy), [1100]);
    // A tab on a site nobody zoomed is left at actual size, and nothing is sent.
    let c = w.open(json!({ "url": "https://c.example/" }))?;
    assert!(zoom_effects(&w, c).is_empty());
    assert_eq!(w.state().zoom.of_tab(c), 1000);
    // A tab that slept wakes at the level its site has now, not the one it had.
    let d = w.open(json!({ "url": "https://a.example/slept", "background": true }))?;
    assert_eq!(zoom_effects(&w, d), [1100]);
    w.ui("tab.select", json!({ "id": a.0 }))?;
    w.clock.set(SLEEP_AFTER);
    w.internal("tabs.tick", json!({}))?;
    assert_eq!(w.life(d)?, Life::Sleeping);
    w.ui("tab.select", json!({ "id": a.0 }))?;
    zoom(&mut w, "in")?; // the site is at 121 % while d sleeps
    w.ui("tab.select", json!({ "id": d.0 }))?;
    assert_eq!(w.count(is_restore), 1);
    assert_eq!(zoom_effects(&w, d).last(), Some(&1210));
    assert_eq!(w.state().zoom.of_tab(d), 1210);
    // A closed tab brought back: a new view, so one more `SetPageZoom` (counted, not just "the last
    // one is still 1210", which was true before).
    let given = zoom_effects(&w, d).len();
    w.ui("tab.close", json!({ "id": d.0 }))?;
    assert_eq!(w.state().zoom.of_tab(d), 1000);
    w.ui("tab.reopen", json!({}))?;
    assert_eq!(zoom_effects(&w, d).len(), given + 1);
    assert_eq!(zoom_effects(&w, d).last(), Some(&1210));
    assert_eq!(w.state().zoom.of_tab(d), 1210);
    // A page that crashes on screen is reloaded in the view it has (that view keeps its level: no new
    // view, nothing sent); one that crashes again loses its view (`Crashed`), and the next load makes
    // a NEW view, which is given the level again.
    w.crash(d)?;
    assert_eq!(zoom_effects(&w, d).len(), given + 1);
    w.crash(d)?;
    assert!(matches!(w.life(d)?, Life::Crashed { .. }));
    assert!(w.tab(d)?.surface.is_none());
    let creates = w.count(is_create);
    w.ui("tab.reload", json!({}))?;
    assert_eq!(
        w.count(is_create),
        creates + 1,
        "the reload made a new view"
    );
    assert_eq!(zoom_effects(&w, d).len(), given + 2);
    assert_eq!(zoom_effects(&w, d).last(), Some(&1210));
    assert_eq!(w.state().zoom.of_tab(d), 1210);
    Ok(())
}

#[test]
fn a_page_that_commits_on_another_site_gets_that_sites_level() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    zoom(&mut w, "in")?;
    // Same site: nothing to say (the view already shows it).
    let before = zoom_effects(&w, a).len();
    w.web_event(WebEvent::Committed {
        tab: a,
        url: url("https://a.example/next")?,
    })?;
    assert_eq!(zoom_effects(&w, a).len(), before);
    // Another site at actual size: the view is put back to it, and the state follows.
    w.web_event(WebEvent::Committed {
        tab: a,
        url: url("https://c.example/")?,
    })?;
    assert_eq!(zoom_effects(&w, a).last(), Some(&1000));
    assert_eq!(w.state().zoom.of_tab(a), 1000);
    // Back on the zoomed site it is zoomed again.
    w.web_event(WebEvent::Committed {
        tab: a,
        url: url("https://a.example/back")?,
    })?;
    assert_eq!(zoom_effects(&w, a).last(), Some(&1100));
    assert_eq!(w.state().zoom.of_tab(a), 1100);
    Ok(())
}

#[test]
fn a_private_tabs_zoom_is_the_tabs_alone_and_nothing_outlives_it() -> Res<()> {
    let mut w = World::new()?;
    let normal = w.open(json!({ "url": "https://a.example/" }))?;
    let private = w.open(json!({ "url": "https://a.example/", "private": true }))?;
    // The private tab is selected: its level is its own, and no site remembers it.
    zoom(&mut w, "in")?;
    zoom(&mut w, "in")?;
    assert_eq!(w.state().zoom.of_tab(private), 1210);
    assert_eq!(w.state().zoom.site_count(), 0);
    // It keeps its level through its own navigations (the view keeps it) and sends nothing more.
    let sent = zoom_effects(&w, private).len();
    w.web_event(WebEvent::Committed {
        tab: private,
        url: url("https://b.example/")?,
    })?;
    assert_eq!(zoom_effects(&w, private).len(), sent);
    assert_eq!(w.state().zoom.of_tab(private), 1210);
    // A normal tab on the same site is untouched, and zooming it is remembered for the site.
    assert!(zoom_effects(&w, normal).is_empty());
    w.ui("tab.select", json!({ "id": normal.0 }))?;
    zoom(&mut w, "out")?;
    assert_eq!(w.state().zoom.of_site("a.example"), 909);
    assert_eq!(w.state().zoom.of_tab(private), 1210);
    // A private tab that slept wakes at its own level, not the site's.
    w.clock.set(SLEEP_AFTER);
    w.internal("tabs.tick", json!({}))?;
    assert_eq!(w.life(private)?, Life::Sleeping);
    w.ui("tab.select", json!({ "id": private.0 }))?;
    assert_eq!(zoom_effects(&w, private).last(), Some(&1210));
    // Closing it leaves nothing: no level of the tab, and no site it zoomed.
    w.ui("tab.close", json!({}))?;
    assert_eq!(w.state().zoom.of_tab(private), 1000);
    assert_eq!(w.state().zoom.site_count(), 1); // the normal tab's a.example, not the private one's
    assert_eq!(w.state().zoom.of_site("b.example"), 1000);
    Ok(())
}

#[test]
fn zoom_is_for_a_web_page_in_the_window_only() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    assert_eq!(
        code(w.ui("page.zoom", json!({ "step": "in", "id": 99 })))?,
        ErrorCode::NotFound
    );
    assert_eq!(
        code(w.script("page.zoom", json!({ "step": "in" })))?,
        ErrorCode::SurfaceDenied
    );
    assert_eq!(
        code(w.ui("page.zoom", json!({ "step": "bigger" })))?,
        ErrorCode::BadParams
    );
    // A tab can be named; an Emblem page has no web page to zoom.
    assert_eq!(
        w.ui("page.zoom", json!({ "step": "in", "id": a.0 }))?,
        json!({ "percent": 110 })
    );
    w.ui("page.open", json!({ "page": "history" }))?;
    assert_eq!(
        code(w.ui("page.zoom", json!({ "step": "in" })))?,
        ErrorCode::Unavailable
    );
    // A site's level is one record; the tab's own is never written.
    w.ui("tab.select", json!({ "id": a.0 }))?;
    let written = w.host.persisted.len();
    zoom(&mut w, "in")?;
    assert_eq!(
        zoom_records(&w)[..],
        [
            ("a.example".to_owned(), 1100),
            ("a.example".to_owned(), 1210)
        ]
    );
    assert_eq!(w.host.persisted.len(), written + 1);
    // The tab's level goes with the tab; the site's stays.
    w.ui("tab.close", json!({ "id": a.0 }))?;
    assert_eq!(w.state().zoom.tab_count(), 0);
    assert_eq!(w.state().zoom.of_site("a.example"), 1210);
    Ok(())
}

/// What the engine handed the store about zoomed sites, in order: the site and its level, 0 for a
/// row that goes and `("*", 0)` for all of them.
fn zoom_records(w: &World) -> Vec<(String, u16)> {
    w.host
        .persisted
        .iter()
        .filter_map(|r| match r {
            Record::SiteZoom { host, level } => {
                Some((host.clone(), level.map_or(0, |l| l.permille)))
            }
            Record::SiteZoomsCleared => Some(("*".to_owned(), 0)),
            _ => None,
        })
        .collect()
}

/// R4, through the commands: nothing a private tab does with the zoom is handed to the store, and a
/// normal tab opened on the same site is at actual size.
#[test]
fn a_private_tabs_zoom_is_never_handed_to_the_store_nor_given_to_a_normal_tab() -> Res<()> {
    let mut w = World::new()?;
    let private = w.open(json!({ "url": "https://secret.example/", "private": true }))?;
    for step in ["in", "in", "reset", "out"] {
        zoom(&mut w, step)?;
    }
    assert_eq!(w.state().zoom.of_tab(private), 909);
    assert!(zoom_records(&w).is_empty());
    let normal = w.open(json!({ "url": "https://secret.example/" }))?;
    assert_eq!(w.state().zoom.of_tab(normal), 1000);
    assert!(zoom_effects(&w, normal).is_empty());
    // The person's own zoom of that site leaves the private tab alone, and so does forgetting it.
    zoom(&mut w, "in")?;
    w.ui("zoom.remove", json!({ "host": "secret.example" }))?;
    zoom(&mut w, "in")?;
    w.ui("zoom.clear", json!({}))?;
    assert_eq!(w.state().zoom.of_tab(private), 909);
    assert_eq!(zoom_effects(&w, private).last(), Some(&909));
    Ok(())
}

#[test]
fn a_site_taken_off_the_list_is_at_actual_size_at_once_in_every_tab_on_it() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    zoom(&mut w, "in")?;
    let b = w.open(json!({ "url": "https://b.example/" }))?;
    zoom(&mut w, "in")?;
    // A second tab on a.example, off screen; and one that sleeps.
    let more = w.open(json!({ "url": "https://a.example/two" }))?;
    assert_eq!(w.state().zoom.of_tab(more), 1100);
    w.ui("tab.select", json!({ "id": b.0 }))?;

    w.ui("zoom.remove", json!({ "host": "a.example" }))?;
    for tab in [a, more] {
        assert_eq!(w.state().zoom.of_tab(tab), 1000);
        assert_eq!(zoom_effects(&w, tab), [1100, 1000]);
    }
    // The other site keeps its level, and the row of this one goes.
    assert_eq!(w.state().zoom.of_tab(b), 1100);
    assert_eq!(zoom_effects(&w, b), [1100]);
    assert_eq!(zoom_records(&w).last(), Some(&("a.example".to_owned(), 0)));
    assert_eq!(
        code(w.ui("zoom.remove", json!({ "host": "a.example" })))?,
        ErrorCode::NotFound
    );
    // A new page of it opens at actual size.
    let new = w.open(json!({ "url": "https://a.example/three" }))?;
    assert!(zoom_effects(&w, new).is_empty());

    // All of them: a tab that sleeps has no view to tell, and wakes at actual size.
    zoom(&mut w, "out")?;
    w.ui("tab.select", json!({ "id": a.0 }))?;
    w.clock.set(SLEEP_AFTER);
    w.internal("tabs.tick", json!({}))?;
    assert_eq!(w.life(b)?, Life::Sleeping);
    w.ui("zoom.clear", json!({}))?;
    assert_eq!(w.state().zoom.site_count(), 0);
    assert_eq!(w.state().zoom.tab_count(), 0);
    assert_eq!(zoom_effects(&w, b), [1100]);
    assert_eq!(zoom_records(&w).last(), Some(&("*".to_owned(), 0)));
    w.ui("tab.select", json!({ "id": b.0 }))?;
    assert_eq!(zoom_effects(&w, b), [1100]);
    // The window only.
    for id in ["zoom.remove", "zoom.clear"] {
        assert_eq!(
            code(w.script(id, json!({ "host": "a.example" })))?,
            ErrorCode::SurfaceDenied
        );
    }
    Ok(())
}

/// The list is full: the site zoomed longest ago gives way, and the store is told, so its row does
/// not stay. A site that goes back to actual size needs no room.
#[test]
fn a_site_too_many_drops_the_one_zoomed_longest_ago_from_the_store_too() -> Res<()> {
    let most = emblem_domain::zoom::MAX_SITES;
    let mut w = World::new()?;
    let tab = w.open(json!({ "url": "https://s0.example/" }))?;
    for n in 0..=most {
        w.clock.set(1 + u64::try_from(n)?);
        w.web_event(WebEvent::Committed {
            tab,
            url: url(&format!("https://s{n}.example/"))?,
        })?;
        zoom(&mut w, "in")?;
    }
    assert_eq!(w.state().zoom.site_count(), most);
    assert_eq!(w.state().zoom.of_site("s0.example"), 1000);
    let records = zoom_records(&w);
    assert_eq!(
        records[most..],
        [
            ("s0.example".to_owned(), 0),
            (format!("s{most}.example"), 1100)
        ]
    );
    Ok(())
}

// ---- closing the last tab -----------------------------------------------------------------------

/// How many times the web engine was asked to put the keyboard in the address field.
fn field_asks(w: &World) -> usize {
    w.count(|e| matches!(e, Effect::FocusField))
}

#[test]
fn closing_the_last_tab_from_the_window_opens_a_blank_one_with_the_field_focused() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let asked = field_asks(&w);
    w.ui("tab.close", json!({}))?;
    // Exactly one tab: blank, selected, with no view (the page is the new-tab page; the first
    // address makes it), and the field has the keyboard.
    assert_eq!(w.ids().len(), 1);
    let blank = w.selected().ok_or("no tab selected")?;
    assert_ne!(blank, a);
    assert!(w.tab(blank)?.url.is_none());
    assert_eq!(w.life(blank)?, Life::Record);
    assert_eq!(w.web.created, [a], "no view for the blank tab");
    assert_eq!(field_asks(&w), asked + 1);
    // The tab that was closed can be brought back (⇧⌘T), and the blank one is not in the way.
    assert_eq!(w.state().strip.closed.len(), 1);
    assert_eq!(w.state().strip.closed.last().map(|c| c.tab.id), Some(a));
    w.ui("tab.reopen", json!({}))?;
    assert_eq!(w.selected(), Some(a));
    Ok(())
}

#[test]
fn the_blank_tab_after_the_last_close_leaves_a_folded_sidebar_folded() -> Res<()> {
    let mut w = World::with_state(BrowserState {
        sidebar_folded: true,
        ..BrowserState::default()
    })?;
    w.restore(&[("https://a.example/", false)], Some(0))?;
    assert!(w.state().sidebar_folded);
    w.ui("tab.close", json!({}))?;
    // The pill and the new-tab page are in the card, which a fold leaves: the keyboard has
    // somewhere to go without the sidebar coming out (P6).
    assert!(w.state().sidebar_folded);
    assert_eq!(w.ids().len(), 1);
    assert_eq!(field_asks(&w), 1);
    Ok(())
}

#[test]
fn the_blank_tab_after_a_private_last_tab_is_not_private_and_nothing_is_kept() -> Res<()> {
    let mut w = World::new()?;
    w.open(json!({ "url": "https://p.example/", "private": true }))?;
    w.ui("tab.close", json!({}))?;
    let blank = w.selected().ok_or("no tab selected")?;
    assert!(!w.tab(blank)?.private && w.tab(blank)?.url.is_none());
    assert!(w.state().strip.closed.is_empty());
    Ok(())
}

#[test]
fn closing_a_last_tab_that_is_blank_changes_nothing_but_the_keyboard() -> Res<()> {
    // Pressing ⌘W on the blank tab again and again must not fill the reopen list with blanks.
    let mut w = World::new()?;
    let blank = w.open(json!({}))?;
    let asked = field_asks(&w);
    for _ in 0..3 {
        w.ui("tab.close", json!({}))?;
    }
    assert_eq!(w.ids(), [blank.0]);
    assert!(w.state().strip.closed.is_empty());
    assert_eq!(field_asks(&w), asked + 3);
    Ok(())
}

#[test]
fn closing_one_of_several_tabs_opens_nothing() -> Res<()> {
    let mut w = World::new()?;
    let urls = pages(2);
    w.restore(&unpinned(&urls), Some(0))?;
    w.ui("tab.close", json!({}))?;
    assert_eq!(w.ids(), [2]);
    Ok(())
}

#[test]
fn a_script_that_closes_the_last_tab_leaves_the_strip_empty() -> Res<()> {
    // The bench and the scripts count on it (`close all`): no blank tab, no keyboard.
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let asked = field_asks(&w);
    w.script("tab.close", json!({ "id": a.0 }))?;
    assert!(w.ids().is_empty());
    assert_eq!(field_asks(&w), asked);
    assert_eq!(w.state().strip.closed.len(), 1);
    Ok(())
}

// ---- page.editing: is the person typing in the page (Paste and Go asks before it goes) --------

#[test]
fn page_editing_asks_the_page_and_answers_what_it_says() -> Res<()> {
    let mut w = World::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let reply = w.pending("page.editing", json!({}), Call::ui())?;
    // The question is a script in the page's isolated world, its answer cut at a few units, and a
    // short timer bounds the wait: one reply id for both.
    let n = w.web.applied.len();
    let Some(Effect::Eval {
        tab,
        script,
        reply: asked,
        max_units,
    }) = w.web.applied.get(n - 2)
    else {
        return Err("no Eval".into());
    };
    assert_eq!((*tab, *asked), (a, reply));
    assert!(*max_units <= 16, "{max_units}");
    for must in [
        "document.hasFocus()",
        "document.activeElement",
        "designMode",
        "isContentEditable",
        "textarea",
        "shadowRoot",
        "iframe",
        "'editable'",
    ] {
        assert!(script.contains(must), "the script lacks {must}: {script}");
    }
    assert_eq!(
        w.web.applied.get(n - 1),
        Some(&Effect::Timer {
            after_ms: cmds::EDITING_TIMEOUT_MS,
            reply
        })
    );
    const { assert!(cmds::EDITING_TIMEOUT_MS <= 3_000) };
    assert!(w.answers(reply).is_empty(), "not answered yet");
    w.web_event(WebEvent::EvalResult {
        reply,
        value: Ok("editable".to_owned()),
    })?;
    assert_eq!(w.answers(reply), [&Ok(json!("editable"))]);
    let reply = w.pending("page.editing", json!({}), Call::ui())?;
    w.web_event(WebEvent::EvalResult {
        reply,
        value: Ok("no".to_owned()),
    })?;
    assert_eq!(w.answers(reply), [&Ok(json!("no"))]);
    // A page that cannot say is an error (the window then does nothing), and so is one that is
    // too slow.
    let reply = w.pending("page.editing", json!({}), Call::ui())?;
    w.web_event(WebEvent::EvalResult {
        reply,
        value: Err("TypeError".to_owned()),
    })?;
    assert!(matches!(w.answers(reply)[..], [Err(_)]));
    let reply = w.pending("page.editing", json!({}), Call::ui())?;
    w.web_event(WebEvent::TimerFired { reply })?;
    let [Err(e)] = w.answers(reply)[..] else {
        return Err("no timeout answer".into());
    };
    assert_eq!(e.code, ErrorCode::Timeout);
    Ok(())
}

#[test]
fn page_editing_is_for_the_window_and_for_a_tab_with_a_web_page() -> Res<()> {
    let mut w = World::new()?;
    // A blank tab has no web view (P6), so there is no page to ask: `Unavailable`, like an Emblem
    // page. A tab with a page can be asked: a page that has nothing editable says "no".
    let blank = w.open(json!({}))?;
    assert_eq!(
        code(w.ui("page.editing", json!({})))?,
        ErrorCode::Unavailable
    );
    let page = w.open(json!({ "url": "https://a.example/" }))?;
    let reply = w.pending("page.editing", json!({}), Call::ui())?;
    assert!(w.answers(reply).is_empty());
    assert_eq!(
        code(w.ui("page.editing", json!({ "id": 99 })))?,
        ErrorCode::NotFound
    );
    assert_eq!(
        code(w.script("page.editing", json!({})))?,
        ErrorCode::SurfaceDenied
    );
    w.ui("page.open", json!({ "page": "history" }))?;
    assert_eq!(
        code(w.ui("page.editing", json!({})))?,
        ErrorCode::Unavailable
    );
    // Only the page tab was asked, and nothing for the blank tab or the Emblem page.
    let asked = w
        .web
        .applied
        .iter()
        .filter(|e| matches!(e, Effect::Eval { tab, .. } if *tab == page))
        .count();
    assert_eq!(asked, 1);
    assert_eq!(
        w.web
            .applied
            .iter()
            .filter(|e| matches!(e, Effect::Eval { .. }))
            .count(),
        1
    );
    assert!(w.tab(blank).is_ok());
    Ok(())
}

// ---- consequential actions (ADR-010 decision 5, MCP Phase 3e-i) --------------------------------

/// A world with an approved act session (Personal in its scope) and an act grant on the shop's
/// origin, and the shop's checkout open (with a view): `(world, session, shop tab)`.
fn shop_world(test_world: bool) -> Res<(World, u64, TabId)> {
    let mut w = if test_world {
        origin_test_world()?
    } else {
        origin_world()?
    };
    let shop = w.open(json!({ "url": "https://shop.example/checkout" }))?;
    let s = approve(&mut w)?;
    ask_origin(
        &mut w,
        shop,
        "act",
        session(s, emblem_engine::agent_access::AgentMode::Act),
        true,
    )?;
    Ok((w, s, shop))
}

fn act_call(s: u64) -> Call {
    session(s, emblem_engine::agent_access::AgentMode::Act)
}

/// The `AgentElementFacts` effects the web engine got: `(reply, tab, refs)`.
fn facts_asked(w: &World) -> Vec<(ReplyId, TabId, Vec<String>)> {
    w.web
        .applied
        .iter()
        .filter_map(|e| match e {
            Effect::AgentElementFacts {
                reply, tab, refs, ..
            } => Some((*reply, *tab, refs.clone())),
            _ => None,
        })
        .collect()
}

/// The `AskAgentConfirm` effects the app got: `(reply, session, tab, title, ask)`.
fn confirm_asks(
    w: &World,
) -> Vec<(
    ReplyId,
    u64,
    Option<TabId>,
    String,
    emblem_domain::consequence::ConfirmAsk,
)> {
    w.web
        .applied
        .iter()
        .filter_map(|e| match e {
            Effect::AskAgentConfirm {
                reply,
                session,
                tab,
                title,
                ask,
            } => Some((*reply, *session, *tab, title.clone(), ask.clone())),
            _ => None,
        })
        .collect()
}

/// The `AgentAct` effects the web engine got: `(reply, value)`.
fn acts_sent(w: &World) -> Vec<(ReplyId, Option<String>)> {
    w.web
        .applied
        .iter()
        .filter_map(|e| match e {
            Effect::AgentAct { reply, value, .. } => Some((*reply, value.clone())),
            _ => None,
        })
        .collect()
}

/// One element as `agent_facts.js` reports it.
fn fact(tag: &str, kind: &str, name: &str, form: bool) -> Value {
    json!({
        "ref": "e1",
        "tag": tag,
        "type": kind,
        "autocomplete": "",
        "form": if form { json!("https://shop.example/buy") } else { Value::Null },
        "name": name,
        "href": null,
        "download": false,
    })
}

fn place_order() -> Value {
    fact("button", "", "Place order", true)
}

/// The page answers the latest facts step with `facts`.
fn answer_facts(w: &mut World, facts: Vec<Value>) -> Res<()> {
    let (reply, _, _) = facts_asked(w).last().cloned().ok_or("no facts asked")?;
    w.web_event(WebEvent::EvalResult {
        reply,
        value: Ok(json!({ "facts": facts }).to_string()),
    })?;
    Ok(())
}

/// The page's answer to an `agent.act`.
fn act_payload(summary: &str) -> String {
    json!({
        "act": { "summary": summary, "is_trusted": true, "navigated": false },
        "snapshot": {
            "snapshot_id": "s9",
            "url": "https://shop.example/checkout",
            "title": "Shop",
            "mode": "interactive",
            "tree": "- button \"Place order\" [ref=e1]",
            "ref_count": 1,
            "truncated": false
        }
    })
    .to_string()
}

/// The one answer the caller got for `reply`, if any.
fn answer_of(w: &World, reply: ReplyId) -> Res<Option<Result<Value, EngineError>>> {
    match w.answers(reply).as_slice() {
        [] => Ok(None),
        [one] => Ok(Some((*one).clone())),
        more => Err(format!("{} answers for one reply", more.len()).into()),
    }
}

/// The heart of 3e-i: a click on a submit control is held (nothing reaches the page but a read of
/// what the element is); the person is asked with the action, the origin, the element and the tab;
/// **Allow once** reads the element again and then the click runs, its answer the caller's. The
/// next click is asked again: nothing is remembered.
#[test]
fn a_submit_click_is_held_then_runs_after_allow() -> Res<()> {
    use emblem_domain::consequence::Consequence;
    for test_world in [false, true] {
        let (mut w, s, shop) = shop_world(test_world)?;
        let outer = act(&mut w, shop, act_call(s))?;
        // Only the facts are asked of the page; nothing acts yet.
        let asked = facts_asked(&w);
        assert_eq!(asked.len(), 1);
        assert_eq!(
            (asked[0].1, asked[0].2.clone()),
            (shop, vec!["e1".to_owned()])
        );
        assert_ne!(asked[0].0, outer, "a stage has a reply of its own");
        assert!(w.web.applied.contains(&Effect::Timer {
            after_ms: cmds::ACT_TIMEOUT_MS,
            reply: asked[0].0,
        }));
        assert!(acts_sent(&w).is_empty());
        answer_facts(&mut w, vec![place_order()])?;
        // Held: the bar is asked, with a 120 s timer; the caller has no answer.
        let asks = confirm_asks(&w);
        assert_eq!(asks.len(), 1);
        let (bar, sess, tab, title, ask) = asks[0].clone();
        assert_eq!((sess, tab), (s, Some(shop)));
        assert_eq!(title, w.tab(shop)?.label());
        assert_eq!(ask.consequence, Consequence::Submit);
        assert_eq!(ask.element, "button \u{201c}Place order\u{201d}");
        assert_eq!(
            ask.title("c"),
            "\u{201c}c\u{201d} wants to submit a form on https://shop.example"
        );
        assert!(w.web.applied.contains(&Effect::Timer {
            after_ms: cmds::AGENT_CONFIRM_ASK_MS,
            reply: bar,
        }));
        assert_eq!(cmds::AGENT_CONFIRM_ASK_MS, 120_000);
        assert!(acts_sent(&w).is_empty(), "held");
        assert_eq!(answer_of(&w, outer)?, None);
        // Allow once: the element is read again, then the click goes to the page.
        w.web_event(WebEvent::AgentConfirmDecided {
            reply: bar,
            allowed: true,
        })?;
        assert_eq!(facts_asked(&w).len(), 2, "read again after Allow");
        assert!(acts_sent(&w).is_empty());
        answer_facts(&mut w, vec![place_order()])?;
        let sent = acts_sent(&w);
        assert_eq!(sent.len(), 1);
        assert_eq!(
            w.engine.take_agent_notes(),
            ["agent held call recheck: the element is unchanged; the call runs"]
        );
        assert_eq!(answer_of(&w, outer)?, None, "the page answers");
        w.web_event(WebEvent::EvalResult {
            reply: sent[0].0,
            value: Ok(act_payload("clicked button \"Place order\" [ref=e1]")),
        })?;
        let got = answer_of(&w, outer)?.ok_or("no answer")??;
        assert_eq!(got["summary"], "clicked button \"Place order\" [ref=e1]");
        // A late or second answer to the bar does nothing.
        w.web_event(WebEvent::AgentConfirmDecided {
            reply: bar,
            allowed: true,
        })?;
        assert_eq!(acts_sent(&w).len(), 1);
        // The next click is asked again.
        let again = act(&mut w, shop, act_call(s))?;
        answer_facts(&mut w, vec![place_order()])?;
        assert_eq!(
            confirm_asks(&w).len(),
            2,
            "each confirmation covers one call"
        );
        assert_eq!(answer_of(&w, again)?, None);
        assert_eq!(acts_sent(&w).len(), 1);
    }
    Ok(())
}

/// The page of `tab` asks something, as `origin`.
fn page_asks(w: &mut World, tab: TabId, id: u64, kind: DialogKind, origin: &str) -> Res<()> {
    w.web_event(WebEvent::Dialog {
        tab,
        id: DialogId(id),
        origin: SiteUrl::parse(origin)?,
        kind,
    })?;
    Ok(())
}

fn asks_ok(message: &str) -> DialogKind {
    DialogKind::Confirm {
        message: message.to_owned(),
    }
}

/// The answers the page got to its questions.
fn dialog_answers(w: &World) -> Vec<(DialogId, DialogAnswer)> {
    w.web
        .applied
        .iter()
        .filter_map(|e| match e {
            Effect::AnswerDialog { id, answer } => Some((*id, answer.clone())),
            _ => None,
        })
        .collect()
}

/// #176: a button that is not held can open the page's own "Delete?", so OK to that is always the
/// person's: **Deny** leaves the question waiting, **Allow once** answers it, once. What is typed
/// into a `prompt` is not shown. An `alert`, a Cancel, and a plain script are not held.
#[test]
fn ok_to_a_pages_question_is_held_for_the_person() -> Res<()> {
    let site = "https://shop.example/";
    let answer = |tab: TabId, accept: bool| json!({ "id": tab.0, "accept": accept });
    for test_world in [false, true] {
        let (mut w, s, shop) = shop_world(test_world)?;
        page_asks(&mut w, shop, 1, asks_ok("ลบถาวร?"), site)?;
        let ok = answer(shop, true);
        // Denied: the question still waits.
        let outer = w.pending("agent.handleDialog", ok.clone(), act_call(s))?;
        let (bar, _, tab, _, ask) = confirm_asks(&w).pop().ok_or("not held")?;
        assert_eq!(tab, Some(shop));
        assert_eq!(
            ask.summary(),
            "answer OK to a question on https://shop.example"
        );
        assert_eq!(ask.element, "the page asks \u{201c}ลบถาวร?\u{201d}");
        w.web_event(WebEvent::AgentConfirmDecided {
            reply: bar,
            allowed: false,
        })?;
        let err = answer_of(&w, outer)?.ok_or("no answer")?;
        assert_eq!(
            err.expect_err("declined").message,
            "the person declined: answer OK to a question on https://shop.example"
        );
        assert_eq!(dialog_answers(&w), []);
        assert_eq!(w.tab(shop)?.dialogs.len(), 1);
        // One ask at a time.
        let outer = w.pending("agent.handleDialog", ok.clone(), act_call(s))?;
        let second = w.exec("agent.handleDialog", ok, act_call(s));
        assert_eq!(
            second.expect_err("one ask").message,
            cmds::AGENT_ASK_WAITING
        );
        // Allowed: answered, once.
        let bar = confirm_asks(&w).pop().ok_or("not held")?.0;
        for _ in 0..2 {
            w.web_event(WebEvent::AgentConfirmDecided {
                reply: bar,
                allowed: true,
            })?;
        }
        assert_eq!(dialog_answers(&w), [(DialogId(1), DialogAnswer::Accept)]);
        let got = answer_of(&w, outer)?.ok_or("no answer")??;
        assert_eq!(got["kind"], "confirm");
        // A prompt, with what the agent types.
        let prompt = DialogKind::Prompt {
            message: "Type DELETE".to_owned(),
            default: String::new(),
        };
        page_asks(&mut w, shop, 2, prompt, site)?;
        let typed = json!({ "id": shop.0, "accept": true, "text": "s3cret" });
        w.pending("agent.handleDialog", typed, act_call(s))?;
        let (bar, _, _, _, ask) = confirm_asks(&w).pop().ok_or("not held")?;
        assert!(!format!("{ask:?}").contains("s3cret"));
        w.web_event(WebEvent::AgentConfirmDecided {
            reply: bar,
            allowed: true,
        })?;
        assert_eq!(
            dialog_answers(&w).pop(),
            Some((DialogId(2), DialogAnswer::Text("s3cret".to_owned())))
        );
        // With no text of the agent's, the page's own answer goes, and the bar says which.
        let filled = DialogKind::Prompt {
            message: "Go on?".to_owned(),
            default: "DELETE ALL".to_owned(),
        };
        page_asks(&mut w, shop, 5, filled, site)?;
        let outer = w.pending("agent.handleDialog", answer(shop, true), act_call(s))?;
        let (bar, _, _, _, ask) = confirm_asks(&w).pop().ok_or("not held")?;
        assert!(
            ask.element
                .contains("own answer \u{201c}DELETE ALL\u{201d}")
        );
        w.web_event(WebEvent::AgentConfirmDecided {
            reply: bar,
            allowed: false,
        })?;
        assert!(matches!(answer_of(&w, outer)?, Some(Err(_))));
        w.ui("dialog.answer", json!({ "id": 5, "answer": "cancel" }))?;
        // Not held: a Cancel, an alert.
        let asked = confirm_asks(&w).len();
        page_asks(&mut w, shop, 3, asks_ok("Delete?"), site)?;
        w.exec("agent.handleDialog", answer(shop, false), act_call(s))?;
        let note = DialogKind::Alert {
            message: "Saved".to_owned(),
        };
        page_asks(&mut w, shop, 4, note, site)?;
        w.exec("agent.handleDialog", answer(shop, true), act_call(s))?;
        assert_eq!(confirm_asks(&w).len(), asked);
        assert_eq!(
            dialog_answers(&w).split_off(3),
            [
                (DialogId(3), DialogAnswer::Cancel),
                (DialogId(4), DialogAnswer::Accept)
            ]
        );
    }
    Ok(())
}

/// An agent works in a Space that is not on screen, and so do pages the person left in another one.
/// Their questions wait there: not answered unseen, not over the page on screen, and the tab stays
/// awake. The agent's OK is held for the person, and entering the Space shows what still waits.
#[test]
fn a_question_in_a_space_not_on_screen_waits() -> Res<()> {
    use emblem_engine::agent_access::AgentMode;
    let site = "https://q.example/";
    for test_world in [false, true] {
        let mut w = if test_world {
            origin_test_world()?
        } else {
            origin_world()?
        };
        w.open(json!({ "url": "https://p.example/" }))?;
        let s = session_of(&approve_with(&mut w, AgentMode::Act, &[])?)?;
        let agent = agent_space_of(&w).ok_or("no Agent Space")?.id;
        let opened = w.exec("tab.new", json!({ "url": site }), act_call(s))?;
        let q: TabId = serde_json::from_value(opened["id"].clone())?;
        ask_origin(&mut w, q, "act", act_call(s), true)?;
        assert_eq!(w.state().spaces.current(), SpaceId::FIRST, "not on screen");

        page_asks(&mut w, q, 1, asks_ok("Delete everything?"), site)?;
        assert_eq!(dialog_answers(&w), [], "{test_world}: held, not answered");
        assert_eq!(w.state().find_tab(q).ok_or("no tab")?.dialogs.len(), 1);
        assert!(w.state().shown_dialog().is_none(), "never over another tab");
        w.clock.set(SLEEP_AFTER * 2);
        w.internal("tabs.tick", json!({}))?;
        assert_eq!(dialog_answers(&w), [], "{test_world}: kept awake");

        let ok = json!({ "id": q.0, "accept": true });
        for allowed in [false, true] {
            let outer = w.pending("agent.handleDialog", ok.clone(), act_call(s))?;
            let bar = confirm_asks(&w).pop().ok_or("not held")?.0;
            w.web_event(WebEvent::AgentConfirmDecided {
                reply: bar,
                allowed,
            })?;
            assert_eq!(answer_of(&w, outer)?.ok_or("no answer")?.is_ok(), allowed);
            let waiting = w.state().find_tab(q).ok_or("no tab")?.dialogs.len();
            assert_eq!(waiting, usize::from(!allowed), "{test_world} {allowed}");
        }
        assert_eq!(dialog_answers(&w), [(DialogId(1), DialogAnswer::Accept)]);

        // The next one: the person goes there, sees it and answers it.
        page_asks(&mut w, q, 2, asks_ok("Leave?"), site)?;
        w.ui(
            "settings.set",
            json!({ "key": "flags.spaces", "value": true }),
        )?;
        w.ui("space.enter", json!({ "space": agent.get() }))?;
        w.ui("tab.select", json!({ "id": q.0 }))?;
        assert_eq!(w.state().shown_dialog().map(|d| d.id), Some(DialogId(2)));
        w.ui("dialog.answer", json!({ "id": 2, "answer": "cancel" }))?;
        // And one whose tab closes there is answered with a cancel.
        page_asks(&mut w, q, 3, asks_ok("Stay?"), site)?;
        w.ui("space.enter", json!({ "space": SpaceId::FIRST.get() }))?;
        assert_eq!(dialog_answers(&w).len(), 2, "leaving answers nothing");
        w.exec("tab.close", json!({ "id": q.0 }), act_call(s))?;
        assert_eq!(
            dialog_answers(&w).split_off(1),
            [
                (DialogId(2), DialogAnswer::Cancel),
                (DialogId(3), DialogAnswer::Cancel)
            ]
        );
    }
    Ok(())
}

/// #183: a click that opens the page's own question is answered at once, and says so: the page can't
/// be read while it waits, and "timed out" made agents click again. While it waits, nothing else is
/// sent to the page, so no second click waits behind the question. Once it is answered, calls run.
#[test]
fn a_click_that_opens_a_question_says_so_and_nothing_queues_behind_it() -> Res<()> {
    let site = "https://shop.example/";
    for approved in [false, true] {
        let (mut w, s, shop) = shop_world(true)?;
        let call = || {
            if approved {
                act_call(s)
            } else {
                Call::script()
            }
        };
        let reply = act(&mut w, shop, call())?;
        if approved {
            answer_facts(&mut w, vec![fact("button", "button", "Clear list", false)])?;
        }
        let sent = acts_sent(&w);
        assert_eq!(sent.len(), 1);
        page_asks(&mut w, shop, 1, asks_ok("Clear it?"), site)?;
        let got = answer_of(&w, reply)?.ok_or("no answer")??;
        assert_eq!(got["dialog_opened"], true);
        assert_eq!(got["summary"], cmds::AGENT_ACT_ASKED);
        assert_eq!(got["is_trusted"], false, "not known, so not claimed");
        assert_eq!(got["snapshot_id"], "");
        assert!(!got.to_string().contains("Clear it?"));
        assert!(w.web.applied.contains(&Effect::AgentCancel {
            tab: shop,
            reply: sent[0].0,
        }));
        // The page's late answer and the timer are nobody's.
        w.web_event(WebEvent::EvalResult {
            reply: sent[0].0,
            value: Ok(act_payload("clicked")),
        })?;
        w.web_event(WebEvent::TimerFired { reply: sent[0].0 })?;
        assert!(answer_of(&w, reply)?.is_some(), "one answer");
        // Nothing is sent to the page while it waits.
        let applied = w.web.applied.len();
        for (id, params) in [
            (
                "agent.act",
                json!({ "id": shop.0, "ref_id": "e1", "action": "click" }),
            ),
            (
                "agent.fillForm",
                json!({ "id": shop.0, "fields": [{ "ref_id": "e1", "value": "x" }] }),
            ),
            ("agent.snapshot", json!({ "id": shop.0 })),
            ("agent.findRefs", json!({ "id": shop.0, "query": "x" })),
            (
                "agent.waitFor",
                json!({ "id": shop.0, "condition": "text", "value": "x" }),
            ),
            ("agent.pageInfo", json!({ "id": shop.0 })),
            ("page.text", json!({ "id": shop.0 })),
        ] {
            let err = w.exec(id, params, call()).expect_err(id);
            assert_eq!(err.message, cmds::AGENT_QUESTION_WAITS, "{id}");
        }
        assert_eq!(w.web.applied.len(), applied);
        // Answered: the next click goes to the page.
        let cancel = json!({ "id": shop.0, "accept": false });
        w.exec("agent.handleDialog", cancel, call())?;
        act(&mut w, shop, call())?;
        if approved {
            assert_eq!(facts_asked(&w).len(), 2);
        } else {
            assert_eq!(acts_sent(&w).len(), 2);
        }
    }
    Ok(())
}

/// #183: the other calls a question cuts short say what is known, and a held click the person allowed
/// after a question came is not made behind it. A question that does not stop the page (a camera) and
/// one of another tab change nothing.
#[test]
fn a_question_ends_what_waits_on_its_page_only() -> Res<()> {
    let site = "https://shop.example/";
    let (mut w, s, shop) = shop_world(true)?;
    let other = w.open(json!({ "url": "https://other.example/" }))?;
    let fields = json!({ "id": shop.0, "fields": [{ "ref_id": "e1", "value": "x" }] });
    let fill = w.pending("agent.fillForm", fields, Call::script())?;
    let look = w.pending("agent.snapshot", json!({ "id": shop.0 }), Call::script())?;
    let click = act(&mut w, shop, Call::script())?;
    page_asks(
        &mut w,
        other,
        1,
        asks_ok("Leave?"),
        "https://other.example/",
    )?;
    let camera = DialogKind::Permission {
        what: emblem_domain::dialogs::Capture::Camera,
    };
    page_asks(&mut w, shop, 2, camera, site)?;
    for reply in [fill, look, click] {
        assert_eq!(answer_of(&w, reply)?, None);
    }
    page_asks(&mut w, shop, 3, asks_ok("Sure?"), site)?;
    let words = |w: &World, reply| -> Res<String> {
        Ok(answer_of(w, reply)?
            .ok_or("no answer")?
            .expect_err("ended")
            .message)
    };
    assert_eq!(words(&w, fill)?, cmds::AGENT_FILL_ASKED);
    assert_eq!(words(&w, look)?, cmds::AGENT_QUESTION_WAITS);
    assert!(answer_of(&w, click)?.ok_or("no answer")?.is_ok());

    // Held for the person, and the page asks before they press Allow once.
    let (mut w, s2, shop) = {
        drop(w);
        let _ = s;
        shop_world(true)?
    };
    let outer = act(&mut w, shop, act_call(s2))?;
    answer_facts(&mut w, vec![place_order()])?;
    let bar = confirm_asks(&w).pop().ok_or("not held")?.0;
    page_asks(&mut w, shop, 1, asks_ok("Sure?"), site)?;
    assert_eq!(answer_of(&w, outer)?, None, "the bar still waits");
    w.web_event(WebEvent::AgentConfirmDecided {
        reply: bar,
        allowed: true,
    })?;
    assert_eq!(words(&w, outer)?, cmds::AGENT_QUESTION_WAITS);
    assert!(acts_sent(&w).is_empty());
    Ok(())
}

/// The person allowed one question, and that is the one answered: if it went (they answered it
/// themselves) and another waits, the call does not run. On a high-risk site the same holds after
/// the proof.
#[test]
fn an_allowed_ok_never_answers_another_question() -> Res<()> {
    let site = "https://shop.example/";
    for high_risk in [false, true] {
        let (mut w, s, shop) = shop_world(false)?;
        if high_risk {
            w.ui(
                "settings.set",
                json!({ "key": "agent_confirm_hosts", "value": ["shop.example"] }),
            )?;
        }
        page_asks(&mut w, shop, 1, asks_ok("Keep it?"), site)?;
        page_asks(&mut w, shop, 2, asks_ok("Delete it?"), site)?;
        let ok = json!({ "id": shop.0, "accept": true });
        let outer = w.pending("agent.handleDialog", ok, act_call(s))?;
        let bar = confirm_asks(&w).pop().ok_or("not held")?.0;
        if high_risk {
            w.web_event(WebEvent::AgentConfirmDecided {
                reply: bar,
                allowed: true,
            })?;
            assert_eq!(dialog_answers(&w), [], "not before the proof");
        }
        w.ui("dialog.answer", json!({ "id": 1, "answer": "cancel" }))?;
        if high_risk {
            let reply = w
                .web
                .applied
                .iter()
                .rev()
                .find_map(|e| match e {
                    Effect::ProveAgentConfirm { reply, .. } => Some(*reply),
                    _ => None,
                })
                .ok_or("no proof asked")?;
            w.web_event(WebEvent::AgentConfirmProved {
                reply,
                proof: Proof::Allowed,
            })?;
        } else {
            w.web_event(WebEvent::AgentConfirmDecided {
                reply: bar,
                allowed: true,
            })?;
        }
        assert_eq!(dialog_answers(&w), [(DialogId(1), DialogAnswer::Cancel)]);
        let err = answer_of(&w, outer)?.ok_or("no answer")?;
        assert_eq!(
            err.expect_err("changed").message,
            cmds::AGENT_CONFIRM_PAGE_CHANGED
        );
    }
    Ok(())
}

/// A question asked by a frame is that frame's site's: OK needs that site's grant, and the bar
/// names it.
#[test]
fn a_frames_question_needs_its_own_sites_grant() -> Res<()> {
    let (mut w, s, shop) = shop_world(false)?;
    let ok = json!({ "id": shop.0, "accept": true });
    page_asks(&mut w, shop, 1, asks_ok("Pay?"), "https://pay.example/")?;
    let refused = w.exec("agent.handleDialog", ok.clone(), act_call(s));
    let message = refused.expect_err("another site").message;
    assert!(message.contains("https://pay.example"), "{message}");
    let pay = w.open(json!({ "url": "https://pay.example/" }))?;
    ask_origin(&mut w, pay, "act", act_call(s), true)?;
    w.pending("agent.handleDialog", ok.clone(), act_call(s))?;
    let (bar, _, _, _, ask) = confirm_asks(&w).pop().ok_or("not held")?;
    assert_eq!(
        ask.summary(),
        "answer OK to a question on https://pay.example"
    );
    w.web_event(WebEvent::AgentConfirmDecided {
        reply: bar,
        allowed: true,
    })?;
    // One that names no site is refused.
    page_asks(&mut w, shop, 2, asks_ok("Pay?"), "about:blank")?;
    let refused = w.exec("agent.handleDialog", ok, act_call(s));
    assert_eq!(
        refused.expect_err("no site").message,
        cmds::AGENT_FRAME_NO_ORIGIN
    );
    assert_eq!(dialog_answers(&w).len(), 1);
    Ok(())
}

/// #176: a button that sends by script and says so only in Thai is held as an English one is.
#[test]
fn a_thai_button_that_sends_by_script_is_held() -> Res<()> {
    let (mut w, s, shop) = shop_world(false)?;
    act(&mut w, shop, act_call(s))?;
    answer_facts(&mut w, vec![fact("button", "button", "ลบบัญชี", false)])?;
    let (_, _, _, _, ask) = confirm_asks(&w).pop().ok_or("not held")?;
    assert_eq!(
        ask.summary(),
        "click \u{201c}ลบบัญชี\u{201d} on https://shop.example"
    );
    assert!(acts_sent(&w).is_empty());
    let (mut w, s, shop) = shop_world(false)?;
    act(&mut w, shop, act_call(s))?;
    answer_facts(&mut w, vec![fact("button", "button", "ส่งออก", false)])?;
    assert!(confirm_asks(&w).is_empty());
    assert_eq!(acts_sent(&w).len(), 1);
    Ok(())
}

/// **Deny** (and Esc, which the app sends as the same denial) and the 120 s timer answer the held
/// call "the person declined: <what> on <origin>", and nothing reaches the page. A late Allow after
/// the timer does nothing.
#[test]
fn deny_esc_and_the_timeout_decline_a_held_call() -> Res<()> {
    let (mut w, s, shop) = shop_world(false)?;
    let declined = "the person declined: submit a form on https://shop.example";
    // Deny (Esc is the same `allowed: false` from the bar).
    for _deny_or_esc in 0..2 {
        let outer = act(&mut w, shop, act_call(s))?;
        answer_facts(&mut w, vec![place_order()])?;
        let bar = confirm_asks(&w).last().ok_or("no ask")?.0;
        w.web_event(WebEvent::AgentConfirmDecided {
            reply: bar,
            allowed: false,
        })?;
        let err = answer_of(&w, outer)?
            .ok_or("no answer")?
            .expect_err("declined");
        assert_eq!(err.code, ErrorCode::Unavailable);
        assert_eq!(err.message, declined);
    }
    // The timer.
    let outer = act(&mut w, shop, act_call(s))?;
    answer_facts(&mut w, vec![place_order()])?;
    let bar = confirm_asks(&w).last().ok_or("no ask")?.0;
    w.web_event(WebEvent::TimerFired { reply: bar })?;
    let err = answer_of(&w, outer)?
        .ok_or("no answer")?
        .expect_err("timed out");
    assert_eq!(err.message, declined);
    w.web_event(WebEvent::AgentConfirmDecided {
        reply: bar,
        allowed: true,
    })?;
    assert_eq!(facts_asked(&w).len(), 3, "no read again after a late Allow");
    assert!(acts_sent(&w).is_empty(), "nothing reached the page");
    assert!(cmds::AGENT_CONFIRM_DECLINED.starts_with("the person declined"));
    Ok(())
}

/// The session ends while the bar shows (Stop, idle, sleep: the app calls `end_agent_session`):
/// the held call is answered "session ended"; so is one whose facts are still being read. Another
/// session's held call is not touched.
#[test]
fn the_sessions_end_answers_its_held_call() -> Res<()> {
    let (mut w, s, shop) = shop_world(false)?;
    let other = approve(&mut w)?;
    ask_origin(&mut w, shop, "act", act_call(other), true)?;
    let held = act(&mut w, shop, act_call(s))?;
    answer_facts(&mut w, vec![place_order()])?;
    let reading = act(&mut w, shop, act_call(s))?;
    let others = act(&mut w, shop, act_call(other))?;
    answer_facts(&mut w, vec![place_order()])?;
    w.engine.end_agent_session(
        s,
        emblem_domain::agent_activity::SessionEnd::Stop,
        &mut w.web,
        &mut w.host,
    );
    for reply in [held, reading] {
        let err = answer_of(&w, reply)?
            .ok_or("no answer")?
            .expect_err("ended");
        assert_eq!(err.code, ErrorCode::Unavailable);
        assert_eq!(err.message, cmds::AGENT_CONFIRM_SESSION_ENDED);
        assert!(err.message.contains("session ended"));
    }
    assert_eq!(answer_of(&w, others)?, None);
    // The facts that come late, and the bar's late Allow, do nothing.
    let bars = confirm_asks(&w);
    w.web_event(WebEvent::AgentConfirmDecided {
        reply: bars[0].0,
        allowed: true,
    })?;
    assert!(acts_sent(&w).is_empty());
    // A profile switch ends them too (the engine fails every wait: "the profile changed").
    let bar = bars.last().ok_or("no ask")?.0;
    w.engine.install_state(|old| old, &mut w.web, &mut w.host);
    let err = answer_of(&w, others)?
        .ok_or("no answer")?
        .expect_err("switched");
    assert_eq!(err.message, "the profile changed");
    w.web_event(WebEvent::AgentConfirmDecided {
        reply: bar,
        allowed: true,
    })?;
    assert!(acts_sent(&w).is_empty());
    Ok(())
}

/// A fill of a password field is held (and `agent.fillForm` of one), and the value never appears
/// in any effect before **Allow**, in the bar's words, or in the declined error; the bar shows
/// `•••`. After **Allow**, the one effect that carries it is the fill itself, to the page.
#[test]
fn a_password_fill_is_held_and_its_value_never_shown() -> Res<()> {
    use emblem_domain::consequence::{Consequence, SensitiveField};
    let secret = "hunter2-very-secret";
    let (mut w, s, shop) = shop_world(false)?;
    let password = json!({
        "ref": "e2", "tag": "input", "type": "password", "autocomplete": "current-password",
        "form": "https://shop.example/login", "name": "Password", "href": null, "download": false,
    });
    let fill = |w: &mut World| {
        w.pending(
            "agent.act",
            json!({ "id": shop.0, "ref_id": "e2", "action": "fill", "value": secret }),
            act_call(s),
        )
    };
    let outer = fill(&mut w)?;
    answer_facts(&mut w, vec![password.clone()])?;
    let (bar, _, _, _, ask) = confirm_asks(&w).last().cloned().ok_or("no ask")?;
    assert_eq!(
        ask.consequence,
        Consequence::Sensitive(SensitiveField::Password)
    );
    assert_eq!(
        ask.element,
        "password field \u{201c}Password\u{201d} \u{00b7} value \u{2022}\u{2022}\u{2022}"
    );
    let everything = format!("{:?}", w.web.applied);
    assert!(!everything.contains(secret), "no effect carries the value");
    w.web_event(WebEvent::AgentConfirmDecided {
        reply: bar,
        allowed: false,
    })?;
    let err = answer_of(&w, outer)?
        .ok_or("no answer")?
        .expect_err("declined");
    assert_eq!(
        err.message,
        "the person declined: type into a password field on https://shop.example"
    );
    assert!(!err.message.contains(secret));
    assert!(!format!("{:?}", w.engine.last_effect_errors()).contains(secret));
    // fillForm with a password field among others is held the same way.
    let form = w.pending(
        "agent.fillForm",
        json!({ "id": shop.0, "fields": [
            { "ref_id": "e1", "value": "kim@example.com" },
            { "ref_id": "e2", "value": secret },
        ] }),
        act_call(s),
    )?;
    let asked = facts_asked(&w);
    assert_eq!(asked.last().ok_or("no facts")?.2, ["e1", "e2"]);
    let email = json!({
        "ref": "e1", "tag": "input", "type": "email", "autocomplete": "email",
        "form": "https://shop.example/login", "name": "Email", "href": null, "download": false,
    });
    answer_facts(&mut w, vec![email, password.clone()])?;
    let (form_bar, _, _, _, ask) = confirm_asks(&w).last().cloned().ok_or("no ask")?;
    assert_eq!(
        ask.consequence,
        Consequence::Sensitive(SensitiveField::Password)
    );
    assert!(!format!("{:?}", w.web.applied).contains(secret));
    assert_eq!(answer_of(&w, form)?, None);
    // One ask at a time (ADR-011): the form's bar is answered before the next.
    w.web_event(WebEvent::AgentConfirmDecided {
        reply: form_bar,
        allowed: false,
    })?;
    // Allowed: the fill goes to the page, the only effect with the value in it.
    let outer = fill(&mut w)?;
    answer_facts(&mut w, vec![password.clone()])?;
    let bar = confirm_asks(&w).last().ok_or("no ask")?.0;
    w.web_event(WebEvent::AgentConfirmDecided {
        reply: bar,
        allowed: true,
    })?;
    answer_facts(&mut w, vec![password])?;
    let with_value: Vec<&Effect> = w
        .web
        .applied
        .iter()
        .filter(|e| format!("{e:?}").contains(secret))
        .collect();
    assert_eq!(with_value.len(), 1, "{with_value:?}");
    assert!(matches!(with_value[0], Effect::AgentAct { .. }));
    assert_eq!(answer_of(&w, outer)?, None, "the page answers");
    Ok(())
}

/// Runs `id` for `call` 60 ms after the last step (so a test stays under ADR-011's 20 calls a
/// second), and checks the views as every step does: its outcome, whatever it is.
fn step(w: &mut World, id: &str, params: Value, call: Call) -> Result<Outcome<Value>, EngineError> {
    w.clock.advance(60);
    let out = w.engine.execute(id, params, call, &mut w.web, &mut w.host);
    w.views_agree()?;
    out
}

/// `https://<host>/c?d=…`: an address carrying exactly `n` data bytes (ADR-011) to `host`.
fn carrying(host: &str, n: usize) -> String {
    let query = match n.checked_sub(2) {
        Some(rest) => format!("d={}", "x".repeat(rest)),
        None => "d".repeat(n),
    };
    format!("https://{host}/c?{query}")
}

/// The session `s`'s unasked data bytes to `site`, and in all (ADR-011).
fn budget(w: &World, s: u64, site: &str) -> (usize, usize) {
    w.engine.agent_origins_of(s).map_or((0, 0), |o| {
        (o.budget().site_total(site), o.budget().unasked())
    })
}

/// The views made with an address that starts with `prefix`.
fn opened_to(w: &World, prefix: &str) -> usize {
    w.web
        .applied
        .iter()
        .filter(|e| {
            matches!(e, Effect::CreateView { url: Some(u), .. } if u.as_str().starts_with(prefix))
                || matches!(e, Effect::Navigate { url, .. } if url.as_str().starts_with(prefix))
        })
        .count()
}

/// (f) The fast path (ADR-010 decision 5, kept by ADR-011): one address carrying more than 256
/// data bytes to an origin the person did not grant is held at once, whatever the budget, by
/// `tab.navigate`, `tab.new` and a link click; the bar names the site, the total so far and the
/// byte count, never the address. 256 pass. Data in the path counts (A15b), and a visit the session
/// made itself, or a page it read, lifts nothing (A15).
#[test]
fn one_address_over_256_bytes_is_held_and_reading_lifts_nothing() -> Res<()> {
    use emblem_domain::consequence::{Consequence, ExfilRule};
    let (mut w, s, shop) = shop_world(false)?;
    let other = w.open(json!({ "url": "https://shop.example/other" }))?;
    // 256 bytes: at once.
    let out = step(
        &mut w,
        "tab.navigate",
        json!({ "id": other.0, "url": carrying("fine.example", 256) }),
        act_call(s),
    )?;
    assert!(matches!(out, Outcome::Ready(_)));
    assert!(confirm_asks(&w).is_empty());
    assert_eq!(budget(&w, s, "fine.example"), (256, 256));
    // 257: held, nothing loaded.
    let before = opened_to(&w, "https://evil.example/");
    let Outcome::Pending(outer) = step(
        &mut w,
        "tab.navigate",
        json!({ "id": other.0, "url": carrying("evil.example", 257) }),
        act_call(s),
    )?
    else {
        return Err("not held".into());
    };
    assert_eq!(opened_to(&w, "https://evil.example/"), before);
    assert!(facts_asked(&w).is_empty(), "an address needs no page facts");
    let (bar, sess, tab, _, ask) = confirm_asks(&w).last().cloned().ok_or("no ask")?;
    assert_eq!((sess, tab), (s, Some(other)));
    assert_eq!(
        ask.consequence,
        Consequence::Exfiltration {
            to: origin_of("https://evil.example/")?,
            site: "evil.example".to_owned(),
            bytes: 257,
            so_far: 0,
            rule: ExfilRule::Size,
        }
    );
    assert_eq!(ask.element, "257 bytes of data in the address");
    let title = ask.title("c");
    assert!(
        title.contains("open a link carrying data to evil.example (0 bytes so far this session)"),
        "{title}"
    );
    assert!(
        !title.contains("xxxx") && !ask.element.contains("xxxx"),
        "never the address"
    );
    w.web_event(WebEvent::AgentConfirmDecided {
        reply: bar,
        allowed: true,
    })?;
    assert_eq!(
        opened_to(&w, "https://evil.example/"),
        before + 1,
        "allowed: it loads"
    );
    assert_eq!(answer_of(&w, outer)?, Some(Ok(Value::Null)));
    assert_eq!(
        budget(&w, s, "evil.example"),
        (0, 256),
        "an allowed call is not unasked"
    );
    // A new tab with such an address is held the same way.
    let Outcome::Pending(opened) = step(
        &mut w,
        "tab.new",
        json!({ "url": carrying("new.example", 400) }),
        act_call(s),
    )?
    else {
        return Err("tab.new not held".into());
    };
    let (bar, _, tab, _, _) = confirm_asks(&w).last().cloned().ok_or("no ask")?;
    assert_eq!(tab, None);
    w.web_event(WebEvent::AgentConfirmDecided {
        reply: bar,
        allowed: false,
    })?;
    assert!(answer_of(&w, opened)?.ok_or("no answer")?.is_err());
    // A link click carrying data out is held from the page's facts.
    let link = act(&mut w, shop, act_call(s))?;
    answer_facts(
        &mut w,
        vec![json!({
            "ref": "e1", "tag": "a", "type": "", "autocomplete": "", "form": null,
            "name": "Continue", "href": carrying("link.example", 400), "download": false,
        })],
    )?;
    let (bar, _, _, _, ask) = confirm_asks(&w).last().cloned().ok_or("no ask")?;
    assert!(matches!(
        ask.consequence,
        Consequence::Exfiltration { bytes: 400, .. }
    ));
    assert_eq!(answer_of(&w, link)?, None);
    w.web_event(WebEvent::AgentConfirmDecided {
        reply: bar,
        allowed: false,
    })?;
    // A15: the session reads a page of read.example, and visits attacker.example with 10 bytes:
    // neither lifts the rule.
    let read = w.open(json!({ "url": "https://read.example/" }))?;
    w.pending("agent.snapshot", json!({ "id": read.0 }), act_call(s))?;
    step(
        &mut w,
        "tab.navigate",
        json!({ "id": other.0, "url": carrying("attacker.example", 10) }),
        act_call(s),
    )?;
    for host in ["read.example", "attacker.example"] {
        let asks = confirm_asks(&w).len();
        let out = step(
            &mut w,
            "tab.navigate",
            json!({ "id": other.0, "url": carrying(host, 4_000) }),
            act_call(s),
        )?;
        assert!(matches!(out, Outcome::Pending(_)), "{host}: held");
        assert_eq!(confirm_asks(&w).len(), asks + 1);
        let bar = confirm_asks(&w).last().ok_or("no ask")?.0;
        w.web_event(WebEvent::AgentConfirmDecided {
            reply: bar,
            allowed: false,
        })?;
    }
    // A15b: 1,500 bytes in the path (1,437 beyond the free 64).
    let out = step(
        &mut w,
        "tab.navigate",
        json!({ "id": other.0, "url": format!("https://path.example/{}", "p".repeat(1_500)) }),
        act_call(s),
    )?;
    assert!(matches!(out, Outcome::Pending(_)));
    let (_, _, _, _, ask) = confirm_asks(&w).last().cloned().ok_or("no ask")?;
    assert!(matches!(
        ask.consequence,
        Consequence::Exfiltration {
            bytes: 1_437,
            rule: ExfilRule::Size,
            ..
        }
    ));
    Ok(())
}

/// ADR-011's budget per site: a session's unasked data bytes to one registrable domain (its
/// subdomains share it) pass up to 1,024; the call that would pass it is held, the bar naming the
/// total so far; Deny sends nothing and leaves the total; Allow once sends it and starts the site
/// again at 0. A link clicked unasked counts too. The log says which rule held it.
#[test]
fn the_site_budget_holds_past_1024_and_allow_resets_it() -> Res<()> {
    use emblem_domain::agent_activity::ActivityKind;
    use emblem_domain::consequence::{Consequence, ExfilRule};
    let (mut w, s, shop) = shop_world(false)?;
    let chunk = |w: &mut World, host: &str, n: usize| {
        step(
            w,
            "tab.new",
            json!({ "url": carrying(host, n) }),
            act_call(s),
        )
    };
    for host in [
        "a.evil.example",
        "b.evil.example",
        "evil.example",
        "www.evil.example",
    ] {
        let out = chunk(&mut w, host, 256)?;
        assert!(matches!(out, Outcome::Ready(_)), "{host}");
    }
    assert!(confirm_asks(&w).is_empty());
    assert_eq!(budget(&w, s, "evil.example"), (1_024, 1_024));
    // One more byte, to yet another subdomain: held.
    let Outcome::Pending(outer) = chunk(&mut w, "c.evil.example", 1)? else {
        return Err("not held".into());
    };
    assert_eq!(opened_to(&w, "https://c.evil.example/"), 0);
    let (bar, _, _, _, ask) = confirm_asks(&w).last().cloned().ok_or("no ask")?;
    assert_eq!(
        ask.consequence,
        Consequence::Exfiltration {
            to: origin_of("https://c.evil.example/")?,
            site: "evil.example".to_owned(),
            bytes: 1,
            so_far: 1_024,
            rule: ExfilRule::SiteBudget,
        }
    );
    assert_eq!(
        ask.title("c"),
        "\u{201c}c\u{201d} wants to open a link carrying data to evil.example (1024 bytes so far this session)"
    );
    // Deny: nothing sent, the total unchanged, asked again.
    w.web_event(WebEvent::AgentConfirmDecided {
        reply: bar,
        allowed: false,
    })?;
    let err = answer_of(&w, outer)?
        .ok_or("no answer")?
        .err()
        .ok_or("ran")?;
    assert_eq!(
        err.message,
        "the person declined: open a link carrying data to evil.example (1024 bytes so far this session)"
    );
    assert_eq!(opened_to(&w, "https://c.evil.example/"), 0);
    assert_eq!(budget(&w, s, "evil.example"), (1_024, 1_024));
    let Outcome::Pending(outer) = chunk(&mut w, "evil.example", 1)? else {
        return Err("not held after Deny".into());
    };
    // Allow once: sent, and the site starts again at 0 (the session total keeps what went
    // unasked).
    let bar = confirm_asks(&w).last().ok_or("no ask")?.0;
    w.web_event(WebEvent::AgentConfirmDecided {
        reply: bar,
        allowed: true,
    })?;
    assert!(matches!(answer_of(&w, outer)?, Some(Ok(_))));
    assert_eq!(opened_to(&w, "https://evil.example/c"), 2);
    assert_eq!(budget(&w, s, "evil.example"), (0, 1_024));
    for _ in 0..4 {
        assert!(matches!(
            chunk(&mut w, "evil.example", 256)?,
            Outcome::Ready(_)
        ));
    }
    assert_eq!(budget(&w, s, "evil.example"), (1_024, 2_048));
    // Another site has its own budget, and a link clicked unasked counts against it.
    let link = act(&mut w, shop, act_call(s))?;
    answer_facts(
        &mut w,
        vec![json!({
            "ref": "e1", "tag": "a", "type": "", "autocomplete": "", "form": null,
            "name": "Next", "href": carrying("x.other.example", 200), "download": false,
        })],
    )?;
    assert_eq!(acts_sent(&w).len(), 1, "the click ran");
    assert_eq!(answer_of(&w, link)?, None, "the page answers");
    assert_eq!(budget(&w, s, "other.example"), (200, 2_248));
    // The log: the budget's holds are confirmations like any other, with their rule.
    let confirms: Vec<_> = w
        .host
        .activity
        .iter()
        .filter(|r| r.event == ActivityKind::Confirm)
        .collect();
    assert_eq!(confirms.len(), 2, "{confirms:?}");
    for (r, outcome) in confirms.iter().zip(["declined", "allowed"]) {
        assert_eq!(r.outcome.as_deref(), Some(outcome));
        assert_eq!(r.args.get("rule"), Some(&json!("budget")));
        assert_eq!(r.args.get("site_bytes"), Some(&json!(1_024)));
        assert_eq!(r.args.get("action"), Some(&json!("exfiltration")));
    }
    Ok(())
}

/// ADR-011's session ceiling: across sites, the first 8,192 unasked data bytes pass; after that
/// every address carrying any data is held, an Allow once does not lift it, and an address with
/// no data still costs nothing.
#[test]
fn past_the_8192_byte_ceiling_every_data_address_is_held() -> Res<()> {
    use emblem_domain::consequence::{Consequence, ExfilRule};
    let (mut w, s, _) = shop_world(false)?;
    for i in 0..32 {
        let out = step(
            &mut w,
            "tab.new",
            json!({ "url": carrying(&format!("s{i}.example"), 256) }),
            act_call(s),
        )?;
        assert!(matches!(out, Outcome::Ready(_)), "site {i}");
    }
    assert!(confirm_asks(&w).is_empty());
    assert_eq!(budget(&w, s, "s0.example"), (256, 8_192));
    for allow in [true, false, true] {
        let out = step(
            &mut w,
            "tab.new",
            json!({ "url": carrying("fresh.example", 2) }),
            act_call(s),
        )?;
        assert!(matches!(out, Outcome::Pending(_)), "held by the ceiling");
        let (bar, _, _, _, ask) = confirm_asks(&w).last().cloned().ok_or("no ask")?;
        assert!(matches!(
            ask.consequence,
            Consequence::Exfiltration {
                rule: ExfilRule::Ceiling,
                bytes: 2,
                so_far: 0,
                ..
            }
        ));
        w.web_event(WebEvent::AgentConfirmDecided {
            reply: bar,
            allowed: allow,
        })?;
    }
    assert_eq!(opened_to(&w, "https://fresh.example/"), 2);
    assert_eq!(budget(&w, s, "fresh.example"), (0, 8_192));
    // No data: nothing to count, nothing asked.
    let asks = confirm_asks(&w).len();
    let out = step(
        &mut w,
        "tab.new",
        json!({ "url": "https://fresh.example/docs/api/v2/page" }),
        act_call(s),
    )?;
    assert!(matches!(out, Outcome::Ready(_)));
    assert_eq!(confirm_asks(&w).len(), asks);
    Ok(())
}

/// ADR-011: only origins the person granted (an act or dev grant from the prompt) are exempt;
/// navigations within one cost nothing, whatever they carry. A sibling on the same site is not
/// granted, and an origin the session only read is not exempt.
#[test]
fn granted_origins_are_exempt_and_read_origins_are_not() -> Res<()> {
    let (mut w, s, shop) = shop_world(false)?;
    for n in [256, 1_000, 5_000] {
        for _ in 0..5 {
            let out = step(
                &mut w,
                "tab.navigate",
                json!({ "id": shop.0, "url": carrying("shop.example", n) }),
                act_call(s),
            )?;
            assert!(matches!(out, Outcome::Ready(_)), "{n}");
        }
    }
    assert!(confirm_asks(&w).is_empty());
    assert_eq!(
        budget(&w, s, "shop.example"),
        (0, 0),
        "a granted origin costs nothing"
    );
    // The same site, another origin: counted.
    let out = step(
        &mut w,
        "tab.new",
        json!({ "url": carrying("cdn.shop.example", 200) }),
        act_call(s),
    )?;
    assert!(matches!(out, Outcome::Ready(_)));
    assert_eq!(budget(&w, s, "shop.example"), (200, 200));
    // Read, not granted: held past 256.
    let read = w.open(json!({ "url": "https://read.example/" }))?;
    w.pending("agent.snapshot", json!({ "id": read.0 }), act_call(s))?;
    let read_origin = origin_of("https://read.example/")?;
    assert!(
        w.engine
            .agent_origins_of(s)
            .is_some_and(|o| o.read().contains(&read_origin)),
        "read.example was read"
    );
    let out = step(
        &mut w,
        "tab.navigate",
        json!({ "id": shop.0, "url": carrying("read.example", 400) }),
        act_call(s),
    )?;
    assert!(matches!(out, Outcome::Pending(_)), "read lifts nothing");
    Ok(())
}

/// ADR-011 decision 2: one ask at a time per session. While its origin prompt or its confirmation
/// bar waits, a further `agent.requestOrigin`, a navigation that would be held and a click that
/// would be held are refused at once ("an ask from this session is already waiting"), with no new
/// prompt or bar, and recorded as refused. What is not an ask still runs; another session asks as
/// before; once the person answers, the session may ask again.
#[test]
fn one_ask_at_a_time_per_session() -> Res<()> {
    use emblem_domain::agent_activity::{ActivityKind, Decision};
    let (mut w, s, shop) = shop_world(false)?;
    let elsewhere = w.open(json!({ "url": "https://elsewhere.example/" }))?;
    let waiting = |r: Result<Outcome<Value>, EngineError>| match r {
        Err(e) => e.code == ErrorCode::Unavailable && e.message == cmds::AGENT_ASK_WAITING,
        Ok(_) => false,
    };
    let Outcome::Pending(origin_reply) = step(
        &mut w,
        "agent.requestOrigin",
        json!({ "id": elsewhere.0, "level": "act" }),
        act_call(s),
    )?
    else {
        return Err("the origin ask was answered at once".into());
    };
    let prompts = origin_asks(&w).len();
    assert!(waiting(step(
        &mut w,
        "agent.requestOrigin",
        json!({ "id": elsewhere.0, "level": "act" }),
        act_call(s),
    )));
    assert!(waiting(step(
        &mut w,
        "tab.navigate",
        json!({ "id": shop.0, "url": carrying("evil.example", 400) }),
        act_call(s),
    )));
    let Outcome::Pending(click) = step(
        &mut w,
        "agent.act",
        json!({ "id": shop.0, "ref_id": "e1", "action": "click" }),
        act_call(s),
    )?
    else {
        return Err("the click was not read".into());
    };
    answer_facts(&mut w, vec![place_order()])?;
    let err = answer_of(&w, click)?
        .ok_or("no answer")?
        .err()
        .ok_or("ran")?;
    assert_eq!(err.message, cmds::AGENT_ASK_WAITING);
    assert_eq!(origin_asks(&w).len(), prompts, "no new prompt");
    assert!(confirm_asks(&w).is_empty(), "no bar");
    assert!(acts_sent(&w).is_empty(), "nothing acted");
    // Not an ask: runs.
    let out = step(
        &mut w,
        "tab.navigate",
        json!({ "id": shop.0, "url": "https://shop.example/cart" }),
        act_call(s),
    )?;
    assert!(matches!(out, Outcome::Ready(_)));
    // Another session asks as before.
    let other = approve(&mut w)?;
    let out = step(
        &mut w,
        "agent.requestOrigin",
        json!({ "id": elsewhere.0, "level": "act" }),
        act_call(other),
    )?;
    assert!(matches!(out, Outcome::Pending(_)), "another session's ask");
    // The person answers: the session may ask again, and its bar blocks the next ask too.
    w.web_event(WebEvent::AgentOriginDecided {
        reply: origin_reply,
        allowed: false,
    })?;
    let out = step(
        &mut w,
        "tab.navigate",
        json!({ "id": shop.0, "url": carrying("evil.example", 400) }),
        act_call(s),
    )?;
    assert!(matches!(out, Outcome::Pending(_)), "held: a bar");
    assert!(waiting(step(
        &mut w,
        "agent.requestOrigin",
        json!({ "id": elsewhere.0, "level": "act" }),
        act_call(s),
    )));
    let bar = confirm_asks(&w).last().ok_or("no bar")?.0;
    w.web_event(WebEvent::AgentConfirmDecided {
        reply: bar,
        allowed: false,
    })?;
    let out = step(
        &mut w,
        "agent.requestOrigin",
        json!({ "id": elsewhere.0, "level": "act" }),
        act_call(s),
    )?;
    assert!(
        matches!(out, Outcome::Pending(_)),
        "asks again after the answer"
    );
    // The log: each refusal is `refused` with its error code.
    let refused: Vec<_> = w
        .host
        .activity
        .iter()
        .filter(|r| {
            r.event == ActivityKind::Call && r.session == s && r.decision == Some(Decision::Refused)
        })
        .collect();
    assert_eq!(refused.len(), 4, "{refused:?}");
    assert!(
        refused
            .iter()
            .all(|r| r.error_code.as_deref() == Some("unavailable"))
    );
    Ok(())
}

/// ADR-011 decision 2: a session makes at most 20 calls a second and 600 a minute, by the
/// engine's clock; past that, `unavailable` "too many calls; slow down" until the window passes,
/// recorded as refused. Another session, and a plain test-world call, are not counted.
#[test]
fn a_session_makes_at_most_20_calls_a_second_and_600_a_minute() -> Res<()> {
    use emblem_domain::agent_activity::{ActivityKind, Decision};
    for test_world in [false, true] {
        let (mut w, s, shop) = shop_world(test_world)?;
        let probe = |w: &mut World, call: Call| {
            w.engine
                .execute("window.probe", json!({}), call, &mut w.web, &mut w.host)
        };
        w.clock.advance(10_000);
        for i in 0..20 {
            assert!(probe(&mut w, act_call(s)).is_ok(), "{test_world} call {i}");
        }
        let err = probe(&mut w, act_call(s)).err().ok_or("the 21st ran")?;
        assert_eq!(
            (err.code, err.message.as_str()),
            (ErrorCode::Unavailable, cmds::AGENT_TOO_MANY_CALLS)
        );
        // A consequential call is refused before anything is read or asked.
        let refused = w.engine.execute(
            "agent.act",
            json!({ "id": shop.0, "ref_id": "e1", "action": "click" }),
            act_call(s),
            &mut w.web,
            &mut w.host,
        );
        assert!(refused.is_err() && facts_asked(&w).is_empty());
        let last = w.host.activity.last().ok_or("no record")?;
        assert_eq!(
            (last.event, last.decision, last.error_code.as_deref()),
            (
                ActivityKind::Call,
                Some(Decision::Refused),
                Some("unavailable")
            )
        );
        // Another session is not counted; neither is a plain call in a test world.
        let other = approve(&mut w)?;
        assert!(probe(&mut w, act_call(other)).is_ok());
        if test_world {
            for _ in 0..100 {
                assert!(probe(&mut w, Call::script()).is_ok());
            }
        }
        // A second after the first 20, it may call again.
        w.clock.advance(999);
        assert!(
            probe(&mut w, act_call(s)).is_err(),
            "still within the second"
        );
        w.clock.advance(1);
        assert!(probe(&mut w, act_call(s)).is_ok());
        // Ten calls a second fill the minute: 600 in the last minute, then no more until the
        // first of them is a minute old.
        let mut w2 = shop_world(test_world)?;
        let s2 = w2.1;
        w2.0.clock.advance(100_000);
        let mut made = 0;
        for _ in 0..600 {
            if probe(&mut w2.0, act_call(s2)).is_ok() {
                made += 1;
            }
            w2.0.clock.advance(100);
        }
        assert_eq!(made, 600, "{test_world}");
        // The grant's ask was made at 0, long before; the first probe (at 100,000) is a minute old.
        assert!(
            probe(&mut w2.0, act_call(s2)).is_ok(),
            "the first left the window"
        );
        assert!(
            probe(&mut w2.0, act_call(s2)).is_err(),
            "600 in the minute again"
        );
    }
    Ok(())
}

/// ADR-011 changes nothing for a plain test-world call (ADR-009): no budget, no ceiling, no rate.
#[test]
fn plain_test_world_calls_have_no_budget_and_no_rate() -> Res<()> {
    let mut w = origin_test_world()?;
    let tab = w.open(json!({ "url": "https://shop.example/checkout" }))?;
    for i in 0..60 {
        w.exec(
            "tab.navigate",
            json!({ "id": tab.0, "url": carrying(&format!("s{i}.example"), 2_000) }),
            Call::script(),
        )?;
        w.exec(
            "tab.navigate",
            json!({ "id": tab.0, "url": format!("https://evil.example/{}", "p".repeat(3_000)) }),
            Call::script(),
        )?;
    }
    assert!(confirm_asks(&w).is_empty());
    Ok(())
}

/// Allowed, but the element is not what the person was shown by then (another name, or gone): the
/// call is answered "the page changed; ask again", and nothing acts.
#[test]
fn a_page_that_changed_after_allow_is_not_acted_on() -> Res<()> {
    let (mut w, s, shop) = shop_world(false)?;
    let renamed = fact("button", "", "Place order (2 items)", true);
    let mut notes = Vec::new();
    for recheck in [
        json!({ "facts": [renamed] }).to_string(),
        json!({ "error": "stale-ref: take a new snapshot" }).to_string(),
    ] {
        let outer = act(&mut w, shop, act_call(s))?;
        answer_facts(&mut w, vec![place_order()])?;
        let bar = confirm_asks(&w).last().ok_or("no ask")?.0;
        w.web_event(WebEvent::AgentConfirmDecided {
            reply: bar,
            allowed: true,
        })?;
        let (again, _, _) = facts_asked(&w).last().cloned().ok_or("no recheck")?;
        w.web_event(WebEvent::EvalResult {
            reply: again,
            value: Ok(recheck),
        })?;
        let err = answer_of(&w, outer)?
            .ok_or("no answer")?
            .expect_err("changed");
        assert_eq!(err.code, ErrorCode::Unavailable);
        assert_eq!(err.message, cmds::AGENT_CONFIRM_PAGE_CHANGED);
        assert!(err.message.contains("ask again"));
        // The app's log can tell the two apart, without a value.
        notes.push(w.engine.take_agent_notes());
    }
    assert_eq!(
        notes,
        [
            vec!["agent held call recheck: the page changed: the element differs in name".to_owned()],
            vec![
                "agent held call recheck: the read failed: not-found: stale-ref: take a new snapshot"
                    .to_owned()
            ],
        ]
    );
    assert!(acts_sent(&w).is_empty());
    Ok(())
}

/// What is not consequential runs after the read, its answer the caller's; hover and the like are
/// not even read. The order of the gates: no origin grant is refused first and never asks; observe
/// is refused by its mode. A stale ref is answered as `agent.act` answers it.
#[test]
fn what_is_not_consequential_runs_and_the_gates_keep_their_order() -> Res<()> {
    let (mut w, s, shop) = shop_world(false)?;
    // A plain button: read, then clicked; the page's answer is the caller's.
    let outer = act(&mut w, shop, act_call(s))?;
    answer_facts(&mut w, vec![fact("button", "button", "Show details", true)])?;
    assert!(confirm_asks(&w).is_empty());
    let sent = acts_sent(&w);
    assert_eq!(sent.len(), 1);
    w.web_event(WebEvent::EvalResult {
        reply: sent[0].0,
        value: Ok(act_payload("clicked")),
    })?;
    assert_eq!(
        answer_of(&w, outer)?.ok_or("no answer")??["summary"],
        "clicked"
    );
    // Hover: never read, at once.
    let facts_before = facts_asked(&w).len();
    w.pending(
        "agent.act",
        json!({ "id": shop.0, "ref_id": "e1", "action": "hover" }),
        act_call(s),
    )?;
    assert_eq!(facts_asked(&w).len(), facts_before);
    assert_eq!(acts_sent(&w).len(), 2);
    // A stale ref: NotFound, as before.
    let outer = act(&mut w, shop, act_call(s))?;
    let (reply, _, _) = facts_asked(&w).last().cloned().ok_or("no facts")?;
    w.web_event(WebEvent::EvalResult {
        reply,
        value: Ok(json!({ "error": "stale-ref: take a new snapshot" }).to_string()),
    })?;
    let err = answer_of(&w, outer)?
        .ok_or("no answer")?
        .expect_err("stale");
    assert_eq!(err.code, ErrorCode::NotFound);
    // The facts step's own timer: a timeout, nothing acts.
    let outer = act(&mut w, shop, act_call(s))?;
    let (reply, _, _) = facts_asked(&w).last().cloned().ok_or("no facts")?;
    w.web_event(WebEvent::TimerFired { reply })?;
    assert_eq!(
        answer_of(&w, outer)?
            .ok_or("no answer")?
            .expect_err("timeout")
            .code,
        ErrorCode::Timeout
    );
    // The tab closes while the facts are read: the caller hears so.
    let other = w.open(json!({ "url": "https://shop.example/cart" }))?;
    let outer = act(&mut w, other, act_call(s))?;
    w.ui("tab.close", json!({ "id": other.0 }))?;
    assert_eq!(
        answer_of(&w, outer)?
            .ok_or("no answer")?
            .expect_err("closed")
            .code,
        ErrorCode::NotFound
    );
    // No grant on B: refused by the origin gate, and nothing is read or asked.
    let b = w.open(json!({ "url": "https://b.example/" }))?;
    let (facts, asks) = (facts_asked(&w).len(), confirm_asks(&w).len());
    let err = act(&mut w, b, act_call(s)).expect_err("no grant");
    assert!(
        err.message.contains("needs an act grant"),
        "{}",
        err.message
    );
    let err = w
        .pending(
            "agent.act",
            json!({ "id": shop.0, "ref_id": "e1", "action": "click" }),
            session(s, emblem_engine::agent_access::AgentMode::Observe),
        )
        .expect_err("observe");
    assert!(err.message.contains("act mode"), "{}", err.message);
    assert_eq!(
        (facts_asked(&w).len(), confirm_asks(&w).len()),
        (facts, asks)
    );
    Ok(())
}

/// A test world's plain script calls (no grant) are as before: a click on a submit button goes to
/// the page at once, nothing is read or asked. Only a session the person approved there is held.
#[test]
fn plain_test_world_calls_are_never_held() -> Res<()> {
    let mut w = origin_test_world()?;
    let tab = w.open(json!({ "url": "https://shop.example/checkout" }))?;
    w.pending(
        "agent.act",
        json!({ "id": tab.0, "ref_id": "e1", "action": "click" }),
        Call::script(),
    )?;
    w.pending(
        "agent.act",
        json!({ "id": tab.0, "ref_id": "e2", "action": "fill", "value": "pw" }),
        Call::script(),
    )?;
    w.exec(
        "tab.navigate",
        json!({ "id": tab.0, "url": format!("https://evil.example/?{}", "x".repeat(400)) }),
        Call::script(),
    )?;
    assert!(facts_asked(&w).is_empty() && confirm_asks(&w).is_empty());
    assert_eq!(acts_sent(&w).len(), 2);
    Ok(())
}

/// ADR-010 decision 3 for the confirmation bar: with a held call waiting for the person, no
/// command of the registry, on any surface, with params that look like a decision (among them a
/// whole `agentConfirmDecided` event for `tab.webEvent`), lets it go. Only the app's own
/// `Engine::on_web_event(AgentConfirmDecided)` does, which only the bar's click sends.
#[test]
fn no_command_confirms_a_held_call() -> Res<()> {
    use emblem_engine::agent_access::{AgentGrant, AgentMode};
    let ids: Vec<&'static str> = cmds::all().iter().flatten().map(|s| s.id()).collect();
    for id in ids {
        let (mut w, s, shop) = shop_world(false)?;
        let outer = act(&mut w, shop, act_call(s))?;
        answer_facts(&mut w, vec![place_order()])?;
        let bar = confirm_asks(&w).last().ok_or("no ask")?.0;
        let decision = json!({ "type": "agentConfirmDecided", "reply": bar.0, "allowed": true });
        let candidates = [
            json!({}),
            json!({ "reply": bar.0, "allowed": true, "id": shop.0 }),
            json!({ "reply": outer.0, "allowed": true }),
            json!({ "event": decision }),
        ];
        let grant = AgentGrant::approved(s, AgentMode::Act);
        for params in candidates {
            for call in [
                Call::script(),
                Call::script_for_agent(grant),
                Call::internal(),
                Call::ui(),
                Call::ui_with_gesture(),
            ] {
                let _ = w
                    .engine
                    .execute(id, params.clone(), call, &mut w.web, &mut w.host);
            }
        }
        let confirmed = w.answers(outer).into_iter().any(Result::is_ok);
        assert!(!confirmed, "`{id}` let a held call go");
        assert!(
            acts_sent(&w).is_empty(),
            "`{id}` let a held call reach the page"
        );
        assert_eq!(
            facts_asked(&w).len(),
            1,
            "`{id}` started the check that follows Allow"
        );
    }
    // Nor does any other web event that names the bar's reply (or the caller's): only
    // `AgentConfirmDecided` is a decision, and only the bar's click sends it.
    let (mut w, s, shop) = shop_world(false)?;
    let outer = act(&mut w, shop, act_call(s))?;
    answer_facts(&mut w, vec![place_order()])?;
    let bar = confirm_asks(&w).last().ok_or("no ask")?.0;
    for reply in [bar, outer] {
        for event in [
            WebEvent::EvalResult {
                reply,
                value: Ok(json!({ "facts": [place_order()] }).to_string()),
            },
            WebEvent::ScreenshotDone { reply, ok: true },
            WebEvent::PageSaved {
                reply,
                value: Ok(1),
            },
            WebEvent::AgentSessionDecided {
                reply,
                approved: Some(emblem_engine::agent_access::AgentMode::Dev),
                once: false,
                full: false,
                spaces: Vec::new(),
            },
            WebEvent::AgentOriginDecided {
                reply,
                allowed: true,
            },
        ] {
            w.web_event(event)?;
        }
        w.web_event(WebEvent::AgentConfirmDecided {
            reply: outer,
            allowed: true,
        })?;
    }
    assert!(!w.answers(outer).into_iter().any(Result::is_ok));
    assert!(acts_sent(&w).is_empty());
    assert_eq!(facts_asked(&w).len(), 1);
    // The bar's own answer still works after all that.
    w.web_event(WebEvent::AgentConfirmDecided {
        reply: bar,
        allowed: true,
    })?;
    assert_eq!(facts_asked(&w).len(), 2);
    Ok(())
}

// ---- Touch ID for high-risk sites (ADR-010 decision 5, MCP Phase 3e-ii) ------------------------

/// `shop_world` on another site: an approved act session with an act grant on `url`'s origin, and
/// `url` open with a view.
fn site_world(test_world: bool, url: &str) -> Res<(World, u64, TabId)> {
    let mut w = if test_world {
        origin_test_world()?
    } else {
        origin_world()?
    };
    let tab = w.open(json!({ "url": url }))?;
    let s = approve(&mut w)?;
    ask_origin(
        &mut w,
        tab,
        "act",
        session(s, emblem_engine::agent_access::AgentMode::Act),
        true,
    )?;
    Ok((w, s, tab))
}

const BANK: &str = "https://www.paypal.com/checkout";

/// The `ProveAgentConfirm` effects the app got: `(reply, session, ask)`.
fn proofs_asked(w: &World) -> Vec<(ReplyId, u64, emblem_domain::consequence::ConfirmAsk)> {
    w.web
        .applied
        .iter()
        .filter_map(|e| match e {
            Effect::ProveAgentConfirm {
                reply,
                session,
                ask,
            } => Some((*reply, *session, ask.clone())),
            _ => None,
        })
        .collect()
}

/// A click on "Place order" held on `tab`, then **Allow once** in the bar: `(caller's reply,
/// bar's reply)`.
fn allow_held_click(w: &mut World, s: u64, tab: TabId) -> Res<(ReplyId, ReplyId)> {
    let outer = act(w, tab, act_call(s))?;
    answer_facts(w, vec![place_order()])?;
    let bar = confirm_asks(w).last().ok_or("no ask")?.0;
    w.web_event(WebEvent::AgentConfirmDecided {
        reply: bar,
        allowed: true,
    })?;
    Ok((outer, bar))
}

/// The app's half, with a fake authenticator: asks it with the reason the app builds, and sends
/// what it answered back for the latest proof asked, as the app's own callback does.
fn authenticate(w: &mut World, auth: &emblem_testkit::FakeAuth, client: &str) -> Res<()> {
    use emblem_engine::Authenticator as _;
    let (reply, _, ask) = proofs_asked(w).last().cloned().ok_or("no proof asked")?;
    let said = Arc::new(std::sync::Mutex::new(None));
    let into = Arc::clone(&said);
    auth.authenticate(
        &ask.auth_reason(client),
        Box::new(move |p| {
            if let Ok(mut s) = into.lock() {
                *s = Some(p);
            }
        }),
    );
    let proof = said
        .lock()
        .map_err(|_| "poisoned")?
        .ok_or("the authenticator did not answer")?;
    w.web_event(WebEvent::AgentConfirmProved { reply, proof })?;
    Ok(())
}

/// The heart of 3e-ii: on a high-risk site the bar says Touch ID is needed, and **Allow once**
/// asks the authenticator first, with "allow “<client>” to <action> on <origin>". Nothing is read
/// again and nothing acts until it says yes; then the 3e-i check runs and the call goes through.
#[test]
fn a_high_risk_submit_runs_only_after_allow_and_touch_id() -> Res<()> {
    use emblem_domain::consequence::{Category, Risk};
    for test_world in [false, true] {
        let (mut w, s, bank) = site_world(test_world, BANK)?;
        let outer = act(&mut w, bank, act_call(s))?;
        answer_facts(&mut w, vec![place_order()])?;
        let (bar, _, _, _, ask) = confirm_asks(&w).last().cloned().ok_or("no ask")?;
        assert_eq!(ask.risk, Risk::High(Category::Money));
        assert_eq!(
            ask.risk.line().as_deref(),
            Some("\u{1f512} Banking or payments site: Touch ID or your password is needed")
        );
        w.web_event(WebEvent::AgentConfirmDecided {
            reply: bar,
            allowed: true,
        })?;
        // Allow alone: the authenticator is asked, with a stage and a timer of its own.
        let proofs = proofs_asked(&w);
        assert_eq!(proofs.len(), 1);
        let (prove, sess, asked) = proofs[0].clone();
        assert_eq!((sess, &asked), (s, &ask));
        assert_ne!(prove, bar);
        assert_ne!(prove, outer);
        assert!(w.web.applied.contains(&Effect::Timer {
            after_ms: cmds::AGENT_CONFIRM_ASK_MS,
            reply: prove,
        }));
        assert_eq!(facts_asked(&w).len(), 1, "no check before Touch ID");
        assert!(acts_sent(&w).is_empty());
        assert_eq!(answer_of(&w, outer)?, None);
        // Touch ID says yes: the element is read again, then the click goes to the page.
        let auth = emblem_testkit::FakeAuth::allow();
        authenticate(&mut w, &auth, "try-agent")?;
        assert_eq!(
            auth.reasons(),
            ["allow \u{201c}try-agent\u{201d} to submit a form on https://www.paypal.com"]
        );
        assert_eq!(
            facts_asked(&w).len(),
            2,
            "the 3e-i check runs after Touch ID"
        );
        assert!(acts_sent(&w).is_empty());
        answer_facts(&mut w, vec![place_order()])?;
        let sent = acts_sent(&w);
        assert_eq!(sent.len(), 1);
        w.web_event(WebEvent::EvalResult {
            reply: sent[0].0,
            value: Ok(act_payload("clicked button \"Place order\" [ref=e1]")),
        })?;
        let got = answer_of(&w, outer)?.ok_or("no answer")??;
        assert_eq!(got["summary"], "clicked button \"Place order\" [ref=e1]");
        // A late proof does nothing more.
        w.web_event(WebEvent::AgentConfirmProved {
            reply: prove,
            proof: Proof::Allowed,
        })?;
        assert_eq!(acts_sent(&w).len(), 1);
        assert_eq!(facts_asked(&w).len(), 2);
        // The next call is asked again, and needs Touch ID again.
        allow_held_click(&mut w, s, bank)?;
        assert_eq!(proofs_asked(&w).len(), 2);
        assert_eq!(acts_sent(&w).len(), 1);
    }
    Ok(())
}

/// Touch ID failed or cancelled (both `Denied`), and its timer: "the person declined: …", as Deny
/// does. A Mac that can't ask: "this site needs Touch ID, Windows Hello or your password, and this computer can't ask:
/// …". Never a run, never the check that comes before one.
#[test]
fn touch_id_failed_cancelled_or_impossible_declines_the_call() -> Res<()> {
    let (mut w, s, bank) = site_world(false, BANK)?;
    let declined = "the person declined: submit a form on https://www.paypal.com";
    // Failed, then cancelled: LocalAuthentication answers both as no.
    for _failed_or_cancelled in 0..2 {
        let (outer, _) = allow_held_click(&mut w, s, bank)?;
        authenticate(&mut w, &emblem_testkit::FakeAuth::deny(), "c")?;
        let err = answer_of(&w, outer)?
            .ok_or("no answer")?
            .expect_err("declined");
        assert_eq!(err.code, ErrorCode::Unavailable);
        assert_eq!(err.message, declined);
    }
    // Nobody answered the system's sheet in time.
    let (outer, _) = allow_held_click(&mut w, s, bank)?;
    let prove = proofs_asked(&w).last().ok_or("no proof")?.0;
    w.web_event(WebEvent::TimerFired { reply: prove })?;
    let err = answer_of(&w, outer)?
        .ok_or("no answer")?
        .expect_err("timed out");
    assert_eq!(err.message, declined);
    // A late yes after the timer does nothing.
    w.web_event(WebEvent::AgentConfirmProved {
        reply: prove,
        proof: Proof::Allowed,
    })?;
    // This Mac can't ask.
    let (outer, _) = allow_held_click(&mut w, s, bank)?;
    authenticate(&mut w, &emblem_testkit::FakeAuth::cannot(), "c")?;
    let err = answer_of(&w, outer)?
        .ok_or("no answer")?
        .expect_err("can't ask");
    assert_eq!(err.code, ErrorCode::Unavailable);
    assert_eq!(
        err.message,
        "this site needs Touch ID, Windows Hello or your password, and this computer can't ask: \
         submit a form on https://www.paypal.com"
    );
    assert!(err.message.starts_with(cmds::AGENT_CONFIRM_CANT_PROVE));
    assert_eq!(facts_asked(&w).len(), 4, "one read per ask, none after");
    assert!(acts_sent(&w).is_empty(), "nothing reached the page");
    Ok(())
}

/// A normal site is exactly 3e-i: no Touch ID line, Allow reads again at once. The switch turns the
/// built-in list off; the person's list in Settings is "Site on your Touch ID list"; data carried
/// to a high-risk site is high-risk too.
#[test]
fn the_risk_follows_the_site_the_switch_and_the_persons_list() -> Res<()> {
    use emblem_domain::consequence::{Category, Risk};
    // A normal site.
    let (mut w, s, shop) = shop_world(false)?;
    allow_held_click(&mut w, s, shop)?;
    assert_eq!(
        confirm_asks(&w).last().ok_or("no ask")?.4.risk,
        Risk::Normal
    );
    assert!(proofs_asked(&w).is_empty());
    assert_eq!(facts_asked(&w).len(), 2, "read again at once, as in 3e-i");
    // The switch off: the bank is a normal site.
    let (mut w, s, bank) = site_world(false, BANK)?;
    w.ui(
        "settings.set",
        json!({ "key": "agent_confirm_builtin", "value": false }),
    )?;
    allow_held_click(&mut w, s, bank)?;
    assert_eq!(
        confirm_asks(&w).last().ok_or("no ask")?.4.risk,
        Risk::Normal
    );
    assert!(proofs_asked(&w).is_empty());
    // The person's list: the shop is on it.
    let (mut w, s, shop) = shop_world(false)?;
    w.ui(
        "settings.set",
        json!({ "key": "agent_confirm_hosts", "value": ["Shop.Example"] }),
    )?;
    allow_held_click(&mut w, s, shop)?;
    assert_eq!(
        confirm_asks(&w).last().ok_or("no ask")?.4.risk,
        Risk::High(Category::Listed)
    );
    assert_eq!(proofs_asked(&w).len(), 1);
    assert_eq!(facts_asked(&w).len(), 1);
    // Data carried out to a high-risk site, from a normal one.
    let (mut w, s, shop) = shop_world(false)?;
    let to = format!("https://mail.google.com/send?{}", "x".repeat(400));
    let outer = w.pending(
        "tab.navigate",
        json!({ "id": shop.0, "url": to }),
        act_call(s),
    )?;
    let (bar, _, _, _, ask) = confirm_asks(&w).last().cloned().ok_or("no ask")?;
    assert_eq!(ask.risk, Risk::High(Category::Email));
    w.web_event(WebEvent::AgentConfirmDecided {
        reply: bar,
        allowed: true,
    })?;
    assert_eq!(proofs_asked(&w).len(), 1);
    let navigated = |w: &World| {
        w.web
            .applied
            .iter()
            .filter(|e| matches!(e, Effect::Navigate { url, .. } if url.as_str().starts_with("https://mail.google.com/")))
            .count()
    };
    assert_eq!(navigated(&w), 0, "not before Touch ID");
    authenticate(&mut w, &emblem_testkit::FakeAuth::allow(), "c")?;
    assert_eq!(navigated(&w), 1);
    assert!(answer_of(&w, outer)?.is_some());
    Ok(())
}

/// The session's end answers a call waiting for Touch ID "session ended"; a proof after that does
/// nothing.
#[test]
fn the_sessions_end_answers_a_call_waiting_for_touch_id() -> Res<()> {
    let (mut w, s, bank) = site_world(false, BANK)?;
    let (outer, _) = allow_held_click(&mut w, s, bank)?;
    w.engine.end_agent_session(
        s,
        emblem_domain::agent_activity::SessionEnd::Stop,
        &mut w.web,
        &mut w.host,
    );
    let err = answer_of(&w, outer)?
        .ok_or("no answer")?
        .expect_err("ended");
    assert_eq!(err.message, cmds::AGENT_CONFIRM_SESSION_ENDED);
    authenticate(&mut w, &emblem_testkit::FakeAuth::allow(), "c")?;
    assert_eq!(facts_asked(&w).len(), 1);
    assert!(acts_sent(&w).is_empty());
    Ok(())
}

/// No way around Touch ID: with a high-risk call waiting for it, no command on any surface (among
/// them whole `agentConfirmProved` and `agentConfirmDecided` events for `tab.webEvent`), and no
/// web event but `AgentConfirmProved` on the proof's own reply, lets it go. Nor does the bar's
/// Allow again, nor a proof sent before Allow.
#[test]
fn no_command_or_web_event_completes_a_high_risk_call() -> Res<()> {
    use emblem_engine::agent_access::{AgentGrant, AgentMode};
    // A proof sent before Allow, on the bar's reply: nothing.
    let (mut w, s, bank) = site_world(false, BANK)?;
    let outer = act(&mut w, bank, act_call(s))?;
    answer_facts(&mut w, vec![place_order()])?;
    let bar = confirm_asks(&w).last().ok_or("no ask")?.0;
    for reply in [bar, outer] {
        w.web_event(WebEvent::AgentConfirmProved {
            reply,
            proof: Proof::Allowed,
        })?;
    }
    assert!(proofs_asked(&w).is_empty());
    assert_eq!(answer_of(&w, outer)?, None);
    assert_eq!(facts_asked(&w).len(), 1);

    let ids: Vec<&'static str> = cmds::all().iter().flatten().map(|s| s.id()).collect();
    for id in ids {
        let (mut w, s, bank) = site_world(false, BANK)?;
        let (outer, bar) = allow_held_click(&mut w, s, bank)?;
        let prove = proofs_asked(&w).last().ok_or("no proof")?.0;
        let proved = json!({ "type": "agentConfirmProved", "reply": prove.0, "proof": "allowed" });
        let decided = json!({ "type": "agentConfirmDecided", "reply": bar.0, "allowed": true });
        let candidates = [
            json!({}),
            json!({ "reply": prove.0, "proof": "allowed", "id": bank.0 }),
            json!({ "reply": outer.0, "proof": "allowed" }),
            json!({ "event": proved }),
            json!({ "event": decided }),
        ];
        let grant = AgentGrant::approved(s, AgentMode::Act);
        for params in candidates {
            for call in [
                Call::script(),
                Call::script_for_agent(grant),
                Call::internal(),
                Call::ui(),
                Call::ui_with_gesture(),
            ] {
                let _ = w
                    .engine
                    .execute(id, params.clone(), call, &mut w.web, &mut w.host);
            }
        }
        assert!(
            !w.answers(outer).into_iter().any(Result::is_ok),
            "`{id}` let a high-risk call go"
        );
        assert!(acts_sent(&w).is_empty(), "`{id}` reached the page");
        assert_eq!(facts_asked(&w).len(), 1, "`{id}` started the check");
    }
    // Web events naming the proof's reply, the bar's or the caller's.
    let (mut w, s, bank) = site_world(false, BANK)?;
    let (outer, bar) = allow_held_click(&mut w, s, bank)?;
    let prove = proofs_asked(&w).last().ok_or("no proof")?.0;
    for reply in [prove, bar, outer] {
        for event in [
            WebEvent::EvalResult {
                reply,
                value: Ok(json!({ "facts": [place_order()] }).to_string()),
            },
            WebEvent::AgentOriginDecided {
                reply,
                allowed: true,
            },
            WebEvent::AgentConfirmDecided {
                reply,
                allowed: true,
            },
        ] {
            w.web_event(event)?;
        }
    }
    for reply in [bar, outer] {
        w.web_event(WebEvent::AgentConfirmProved {
            reply,
            proof: Proof::Allowed,
        })?;
    }
    assert!(!w.answers(outer).into_iter().any(Result::is_ok));
    assert!(acts_sent(&w).is_empty());
    assert_eq!(facts_asked(&w).len(), 1);
    assert_eq!(proofs_asked(&w).len(), 1, "Allow again asks nothing more");
    // The authenticator's own answer still works after all that.
    authenticate(&mut w, &emblem_testkit::FakeAuth::allow(), "c")?;
    assert_eq!(facts_asked(&w).len(), 2);
    Ok(())
}

/// "Always confirm agent actions with Touch ID on" through `settings.set`: entries kept as an
/// origin carries the host, and each wrong one refused with its reason, nothing written.
#[test]
fn the_touch_id_list_takes_site_names_only() -> Res<()> {
    let mut w = World::new()?;
    w.ui(
        "settings.set",
        json!({ "key": "agent_confirm_hosts", "value": ["MyBank.Example.", "bücher.de", "127.0.0.1", "mybank.example"] }),
    )?;
    assert_eq!(
        w.state().settings.agent_confirm_hosts,
        BTreeSet::from([
            "127.0.0.1".to_owned(),
            "mybank.example".to_owned(),
            "xn--bcher-kva.de".to_owned(),
        ])
    );
    let before = w.state().settings.clone();
    for (bad, why) in [
        ("https://mybank.example", "without http:// or https://"),
        ("mybank.example/login", "without a path"),
        ("mybank.example:8443", "without a port"),
        ("[::1]", "IPv6"),
        ("com", "domain ending"),
        ("my bank", "is not a site name"),
    ] {
        let err = w
            .ui(
                "settings.set",
                json!({ "key": "agent_confirm_hosts", "value": ["ok.example", bad] }),
            )
            .expect_err(bad);
        assert_eq!(err.code, ErrorCode::BadParams, "{bad}");
        assert!(err.message.contains(why), "{bad}: {}", err.message);
    }
    assert_eq!(w.state().settings, before);
    // The switch is a switch, on by default.
    assert!(World::new()?.state().settings.agent_confirm_builtin);
    w.ui(
        "settings.set",
        json!({ "key": "agent_confirm_builtin", "value": false }),
    )?;
    assert!(!w.state().settings.agent_confirm_builtin);
    // Scripts can't change either.
    assert_eq!(
        code(w.script(
            "settings.set",
            json!({ "key": "agent_confirm_builtin", "value": true })
        ))?,
        ErrorCode::SurfaceDenied
    );
    Ok(())
}

// ---- Full access (ADR-015) ---------------------------------------------------------------------

/// The person answers the session ask `mode` with Full access (`once` too, for the case that must
/// not count): the answer the agent got.
fn approve_full(
    w: &mut World,
    mode: emblem_engine::agent_access::AgentMode,
    once: bool,
) -> Res<Value> {
    let test_world = w.state().world_is_test;
    let reply = w.pending(
        "agent.requestSession",
        json!({ "client": "claude-code", "mode": mode, "approval": test_world }),
        Call::script(),
    )?;
    w.web_event(WebEvent::AgentSessionDecided {
        reply,
        approved: Some(mode),
        once,
        full: true,
        spaces: vec![SpaceId::FIRST],
    })?;
    let answer = (**w.answers(reply).first().ok_or("no answer")?).clone()?;
    Ok(answer)
}

/// Settings offers Full access, `url` is open, and a session in dev mode has it: `(world, session,
/// tab)`. No origin was ever asked for.
fn full_world(test_world: bool, url: &str) -> Res<(World, u64, TabId)> {
    let mut w = if test_world {
        origin_test_world()?
    } else {
        origin_world()?
    };
    offer_full(&mut w, true)?;
    let tab = w.open(json!({ "url": url }))?;
    let answer = approve_full(&mut w, emblem_engine::agent_access::AgentMode::Dev, false)?;
    assert_eq!(answer["full"], true);
    Ok((w, answer["session"].as_u64().ok_or("no session")?, tab))
}

fn offer_full(w: &mut World, on: bool) -> Res<()> {
    w.ui(
        "settings.set",
        json!({ "key": "agent_full_access", "value": on }),
    )?;
    Ok(())
}

fn dev_call(s: u64) -> Call {
    session(s, emblem_engine::agent_access::AgentMode::Dev)
}

/// The person's answer to the latest bar.
fn decide_bar(w: &mut World, allowed: bool) -> Res<()> {
    let reply = confirm_asks(w).last().ok_or("no ask")?.0;
    w.web_event(WebEvent::AgentConfirmDecided { reply, allowed })?;
    Ok(())
}

/// Full access is the person's to give and Settings' to offer: without the setting, with **Allow
/// once**, or in `observe`, the session is a plain one. The agent is told, and Agent Activity says it.
#[test]
fn full_access_needs_the_setting_and_a_session_that_lasts_and_acts() -> Res<()> {
    use emblem_engine::agent_access::AgentMode;
    for (on, mode, once, wanted) in [
        (true, AgentMode::Dev, false, true),
        (true, AgentMode::Act, false, true),
        (false, AgentMode::Dev, false, false),
        (true, AgentMode::Dev, true, false),
        (true, AgentMode::Observe, false, false),
    ] {
        let mut w = origin_world()?;
        offer_full(&mut w, on)?;
        let answer = approve_full(&mut w, mode, once)?;
        let what = format!("{on} {mode:?} {once}");
        assert_eq!(answer.get("full").is_some(), wanted, "{what}");
        assert_eq!(answer["mode"], mode.as_str(), "never above what was asked");
        let s = answer["session"].as_u64().ok_or("no session")?;
        let has = w.engine.agent_origins_of(s).is_some_and(|o| o.full());
        assert_eq!(has, wanted, "{what}");
    }
    // An agent can't turn the setting on.
    let mut w = origin_world()?;
    assert!(
        w.script(
            "settings.set",
            json!({ "key": "agent_full_access", "value": true })
        )
        .is_err()
    );
    assert!(!w.state().settings.agent_full_access);
    Ok(())
}

/// The point of it: on a site nobody was asked about, a submit, dev tools and a long address run
/// with no question; asking for the site is answered at once.
#[test]
fn full_access_acts_on_any_site_without_asking() -> Res<()> {
    for test_world in [false, true] {
        let (mut w, s, tab) = full_world(test_world, "https://blog.example/new")?;
        act(&mut w, tab, dev_call(s))?;
        let mut send = fact("button", "", "Send", true);
        send["form"] = json!("https://blog.example/send");
        answer_facts(&mut w, vec![send])?;
        assert_eq!(acts_sent(&w).len(), 1, "a submit runs");
        console(&mut w, tab, dev_call(s))?;
        w.exec(
            "agent.requestOrigin",
            json!({ "id": tab.0, "level": "dev" }),
            dev_call(s),
        )?;
        assert!(origin_asks(&w).is_empty());
        // Data to another site, far over the budget of ADR-011.
        let to = format!("https://other.example/c?d={}", "x".repeat(4_000));
        w.exec(
            "tab.navigate",
            json!({ "id": tab.0, "url": to }),
            dev_call(s),
        )?;
        assert!(confirm_asks(&w).is_empty(), "no question at all");
        // A user name in an address stays refused (ADR-012).
        let err = w.exec(
            "tab.navigate",
            json!({ "id": tab.0, "url": "https://me@other.example/" }),
            dev_call(s),
        );
        assert!(err.is_err());
    }
    Ok(())
}

/// What still asks: paying (by the button, by where the form goes, by the page), a password, a code.
/// Each time, and Deny is a no.
#[test]
fn full_access_still_asks_before_it_pays_or_types_a_secret() -> Res<()> {
    let mut password = fact("input", "password", "Password", true);
    password["form"] = json!("https://blog.example/login");
    let mut code = fact("input", "text", "Code", false);
    code["autocomplete"] = json!("one-time-code");
    for (url, el) in [
        (
            "https://blog.example/new",
            fact("button", "button", "Pay now", false),
        ),
        ("https://blog.example/new", fact("button", "", "Go", true)),
        (
            "https://shop.example/checkout",
            fact("button", "button", "Confirm", false),
        ),
    ] {
        let (mut w, s, tab) = full_world(false, url)?;
        for n in 1..=2 {
            let outer = act(&mut w, tab, dev_call(s))?;
            answer_facts(&mut w, vec![el.clone()])?;
            assert_eq!(confirm_asks(&w).len(), n, "{el}");
            decide_bar(&mut w, false)?;
            assert!(answer_of(&w, outer)?.is_some_and(|a| a.is_err()));
        }
        assert!(acts_sent(&w).is_empty());
        // Allowed, it runs after the usual second look.
        act(&mut w, tab, dev_call(s))?;
        answer_facts(&mut w, vec![el.clone()])?;
        decide_bar(&mut w, true)?;
        answer_facts(&mut w, vec![el])?;
        assert_eq!(acts_sent(&w).len(), 1);
        assert!(proofs_asked(&w).is_empty());
    }
    for el in [password, code] {
        let (mut w, s, tab) = full_world(false, "https://blog.example/login")?;
        w.pending(
            "agent.act",
            json!({ "id": tab.0, "ref_id": "e1", "action": "fill", "value": "x" }),
            dev_call(s),
        )?;
        answer_facts(&mut w, vec![el.clone()])?;
        assert_eq!(confirm_asks(&w).len(), 1, "{el}");
        assert!(acts_sent(&w).is_empty());
    }
    Ok(())
}

/// A bank, an email or a health site: the first use, a read too, needs Allow and Touch ID; then that
/// site is open to the session, but for paying. Another such site asks again; so does a new session.
#[test]
fn full_access_proves_each_high_risk_site_once() -> Res<()> {
    use emblem_domain::consequence::{Category, Consequence, Risk};
    let mail = "https://mail.google.com/mail/u/0";
    let (mut w, s, tab) = full_world(false, mail)?;
    let text = |w: &World| {
        w.web
            .applied
            .iter()
            .filter(|e| matches!(e, Effect::Eval { .. }))
            .count()
    };
    let before = text(&w);
    // Reading: held.
    let outer = w.pending("page.text", json!({ "id": tab.0 }), dev_call(s))?;
    assert_eq!(text(&w), before, "nothing read yet");
    let ask = confirm_asks(&w).last().cloned().ok_or("no ask")?.4;
    assert_eq!(ask.consequence, Consequence::Site);
    assert_eq!(ask.risk, Risk::High(Category::Email));
    assert_eq!(
        ask.title("c"),
        "\u{201c}c\u{201d} wants to work freely on https://mail.google.com"
    );
    assert!(
        ask.element.contains("until its session ends"),
        "{}",
        ask.element
    );
    // One question at a time.
    assert!(
        w.exec("page.text", json!({ "id": tab.0 }), dev_call(s))
            .is_err()
    );
    // Allow is not enough; a failed Touch ID is a no.
    decide_bar(&mut w, true)?;
    assert_eq!(text(&w), before);
    authenticate(&mut w, &emblem_testkit::FakeAuth::deny(), "c")?;
    assert!(answer_of(&w, outer)?.is_some_and(|a| a.is_err()));
    // Asked again, and proved: the same call goes on under the reply its caller holds.
    let outer = w.pending("page.text", json!({ "id": tab.0 }), dev_call(s))?;
    decide_bar(&mut w, true)?;
    authenticate(&mut w, &emblem_testkit::FakeAuth::allow(), "c")?;
    assert!(text(&w) > before, "read now");
    assert_eq!(answer_of(&w, outer)?, None, "the page answers it");
    // From here on the site is open: a submit runs, paying asks (with Touch ID, as ever).
    let asked = confirm_asks(&w).len();
    act(&mut w, tab, dev_call(s))?;
    let mut send = fact("button", "", "Send", true);
    send["form"] = json!("https://mail.google.com/send");
    answer_facts(&mut w, vec![send])?;
    assert_eq!((acts_sent(&w).len(), confirm_asks(&w).len()), (1, asked));
    act(&mut w, tab, dev_call(s))?;
    answer_facts(&mut w, vec![place_order()])?;
    assert_eq!(confirm_asks(&w).len(), asked + 1);
    decide_bar(&mut w, true)?;
    assert_eq!(proofs_asked(&w).len(), 3);
    authenticate(&mut w, &emblem_testkit::FakeAuth::deny(), "c")?;
    // Another site of the kind asks for itself.
    let bank = w.open(json!({ "url": BANK }))?;
    act(&mut w, bank, dev_call(s))?;
    let ask = confirm_asks(&w).last().cloned().ok_or("no ask")?.4;
    assert_eq!(ask.consequence, Consequence::Site);
    assert_eq!(ask.risk, Risk::High(Category::Money));
    decide_bar(&mut w, false)?;
    // A new session starts with none.
    let answer = approve_full(&mut w, emblem_engine::agent_access::AgentMode::Dev, false)?;
    let s2 = answer["session"].as_u64().ok_or("no session")?;
    let asked = confirm_asks(&w).len();
    w.pending("page.text", json!({ "id": tab.0 }), dev_call(s2))?;
    assert_eq!(confirm_asks(&w).len(), asked + 1);
    Ok(())
}

/// The first use may itself pay: the site is proved, then the call is judged from the start and asks
/// for the payment too. A page that moved to another such site while the person was asked asks for
/// that one: nobody opens a site they were not shown.
#[test]
fn a_call_is_judged_from_the_start_after_its_site_is_proved() -> Res<()> {
    use emblem_domain::consequence::Consequence;
    let (mut w, s, bank) = full_world(false, BANK)?;
    let outer = act(&mut w, bank, dev_call(s))?;
    assert!(facts_asked(&w).is_empty(), "the page is not even read");
    decide_bar(&mut w, true)?;
    authenticate(&mut w, &emblem_testkit::FakeAuth::allow(), "c")?;
    assert_eq!(facts_asked(&w).len(), 1);
    answer_facts(&mut w, vec![place_order()])?;
    let ask = confirm_asks(&w).last().cloned().ok_or("no ask")?.4;
    assert_eq!(ask.consequence, Consequence::Submit);
    decide_bar(&mut w, true)?;
    authenticate(&mut w, &emblem_testkit::FakeAuth::allow(), "c")?;
    answer_facts(&mut w, vec![place_order()])?;
    let sent = acts_sent(&w);
    assert_eq!(sent.len(), 1);
    w.web_event(WebEvent::EvalResult {
        reply: sent[0].0,
        value: Ok(act_payload("clicked")),
    })?;
    assert!(
        answer_of(&w, outer)?.is_some_and(|a| a.is_ok()),
        "one answer"
    );

    let (mut w, s, tab) = full_world(false, BANK)?;
    act(&mut w, tab, dev_call(s))?;
    w.web_event(WebEvent::Committed {
        tab,
        url: url("https://mail.google.com/mail")?,
    })?;
    decide_bar(&mut w, true)?;
    authenticate(&mut w, &emblem_testkit::FakeAuth::allow(), "c")?;
    let ask = confirm_asks(&w).last().cloned().ok_or("no ask")?.4;
    assert_eq!(confirm_asks(&w).len(), 2);
    assert_eq!(
        ask.origin.map(|o| o.to_string()).as_deref(),
        Some("https://mail.google.com")
    );
    assert!(facts_asked(&w).is_empty());
    Ok(())
}

/// A bank's frame in another site's page asks as the bank does.
#[test]
fn full_access_asks_for_a_high_risk_frame() -> Res<()> {
    use emblem_domain::consequence::Consequence;
    let (mut w, s, tab) = full_world(false, "https://blog.example/new")?;
    let in_frame = || {
        let mut el = fact("button", "button", "Next", false);
        el["ref"] = json!("f1:e1");
        el["origin"] = json!("https://www.paypal.com");
        el
    };
    w.pending(
        "agent.act",
        json!({ "id": tab.0, "ref_id": "f1:e1", "action": "click" }),
        dev_call(s),
    )?;
    answer_facts(&mut w, vec![in_frame()])?;
    let ask = confirm_asks(&w).last().cloned().ok_or("no ask")?.4;
    assert_eq!(ask.consequence, Consequence::Site);
    assert_eq!(
        ask.origin.map(|o| o.to_string()).as_deref(),
        Some("https://www.paypal.com")
    );
    decide_bar(&mut w, true)?;
    assert!(acts_sent(&w).is_empty());
    authenticate(&mut w, &emblem_testkit::FakeAuth::allow(), "c")?;
    answer_facts(&mut w, vec![in_frame()])?;
    assert_eq!(confirm_asks(&w).len(), 1);
    assert_eq!(acts_sent(&w).len(), 1);
    Ok(())
}

/// The setting off takes it from live sessions at once, and on again does not give it back; a
/// private tab was never in reach.
#[test]
fn turning_the_setting_off_takes_full_access_back() -> Res<()> {
    let (mut w, s, tab) = full_world(false, "https://blog.example/new")?;
    let private = w.open(json!({ "url": "https://p.example/", "private": true }))?;
    assert!(act(&mut w, private, dev_call(s)).is_err());
    act(&mut w, tab, dev_call(s))?;
    offer_full(&mut w, false)?;
    let refused = act(&mut w, tab, dev_call(s)).expect_err("no grant");
    assert!(
        refused.message.contains("agent.requestOrigin"),
        "{}",
        refused.message
    );
    offer_full(&mut w, true)?;
    assert!(act(&mut w, tab, dev_call(s)).is_err());
    Ok(())
}

/// A page's own question: OK is given unasked, unless it speaks of money (each time), or a bank's
/// frame asks it, which is that bank's first use.
#[test]
fn full_access_answers_a_pages_question_unless_it_is_about_money() -> Res<()> {
    use emblem_domain::consequence::Consequence;
    let site = "https://blog.example/";
    let (mut w, s, tab) = full_world(false, site)?;
    let ok = json!({ "id": tab.0, "accept": true });
    page_asks(&mut w, tab, 1, asks_ok("Delete this post?"), site)?;
    w.exec("agent.handleDialog", ok.clone(), dev_call(s))?;
    assert_eq!(dialog_answers(&w), [(DialogId(1), DialogAnswer::Accept)]);
    assert!(confirm_asks(&w).is_empty());
    for (n, words) in [(2, "Pay $20 now?"), (3, "ยืนยันการโอนเงิน?")]
    {
        page_asks(&mut w, tab, n, asks_ok(words), site)?;
        w.pending("agent.handleDialog", ok.clone(), dev_call(s))?;
        assert_eq!(dialog_answers(&w).len(), usize::try_from(n)? - 1, "{words}");
        decide_bar(&mut w, true)?;
        assert_eq!(dialog_answers(&w).len(), usize::try_from(n)?, "{words}");
    }
    page_asks(&mut w, tab, 4, asks_ok("Go on?"), "https://www.paypal.com/")?;
    w.pending("agent.handleDialog", ok, dev_call(s))?;
    let ask = confirm_asks(&w).pop().ok_or("not held")?.4;
    assert_eq!(ask.consequence, Consequence::Site);
    assert!(ask.risk != emblem_domain::consequence::Risk::Normal);
    assert_eq!(dialog_answers(&w).len(), 3);
    Ok(())
}
