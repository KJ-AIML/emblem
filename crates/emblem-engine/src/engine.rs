//! `Engine`: the one entry point every action goes through (ADR-001 section 5; R5). The window,
//! the script socket and the engine's own wiring all call `Engine::execute`, and nothing else
//! changes the state.
//!
//! Ported from `talvyn-mesh`'s `mesh-engine/src/engine.rs`, made synchronous: no transaction, no
//! outbox. The state is a `BrowserState` the engine owns; a command reads it through `Ctx` and
//! returns events and effects, which the engine applies.
//!
//! `execute` has a fixed order. Each step that fails returns its error and leaves the browser
//! as it was:
//!
//! 1. look the command up (`NotFound`);
//! 2. the call's surface is one of the command's (`SurfaceDenied`);
//! 3. the command's access: `Access::Gesture` needs a `UserGesture` (`GestureRequired`, R7);
//! 4. `available` for the current state (`Unavailable`, or the reason's own code);
//! 5. the params parse (`BadParams`);
//! 6. `run`;
//!
//! Steps 4 to 6 are all command code, so they run under `catch_unwind` (R5; 4 and 5 under one, 6
//! under another, with step 0 between them): a panic in any of them is `Internal`, and the message
//! says which step.
//!
//! 7. the events, in order: `state.apply`, then the record `Persisted::from_event` builds from the
//!    state after that event goes to `Host::persist` (R4: no record for a private tab);
//! 8. the pending replies the command registered are kept;
//! 9. the effects, in order, through `WebEngine::apply`. The surface a `CreateView`,
//!    `RestoreView` or `AdoptView` answers with goes into the tab as one more event,
//!    `Event::TabLife`; an effect
//!    that starts a page load and was accepted marks the tab loading, `Event::TabLoading`. A
//!    `RestoreView` of a tab on screen (the selected one, or its partner in split view) that the web
//!    engine refuses is followed by a
//!    `CreateView` of its URL, so the tab on screen loads fresh instead of staying asleep; when
//!    the restore came with a `Navigate` of that tab right after it, the `CreateView` is made at
//!    the navigation's URL and the `Navigate` is not run (one load, of the new page).
//!
//! 10. when the call changed whether the downloads page is the selected tab, one
//!     `Effect::WatchDownloads {on}` (progress is read only while it is on screen);
//! 0. (between steps 5 and 6, for the sleeper commands only) the web engine is asked which of the
//!    tabs the sleeper would choose float a video, and the state follows it (`sync_floating`): only
//!    for a call that passed steps 1 to 5, so a refused call leaves no trace (Task 14 M-5);
//! 11. when the call moved the selection off a tab to another one and the `float_on_leave` flag is
//!     on, the internal command `pip.leave` for the tab that was left (`float_what_was_left`): it
//!     asks that page to start floating its video. With the flag off nothing is looked at;
//! 12. before step 11, for every page the call took off the screen, the internal command
//!     `tab.askLiveWork` (`ask_what_left_the_screen`): the page is held and asked whether it has text
//!     typed and not sent, or floats a video. Nothing without `Capabilities::live_work`.
//!
//! What `run` collected (events, effects, pendings, the advanced id generator) is applied only
//! after it returned `Ok`: on an error or a panic all of it is dropped, so a failed command
//! consumes no ids either.
//!
//! **Committed, port failed.** Once the events are applied the state is committed and is never
//! rolled back. Each call into a port (`Host::persist`, `WebEngine::apply`, `Host::reply`) is
//! guarded on its own, so neither a refusal nor a panic in a port stops the rest: the next events
//! and effects still run, the call returns `Ok(outcome)`, and the failure is kept for the app to
//! read (`last_effect_errors`): an `ErrorCode::WebEngine` error for an effect the web engine
//! refused, `ErrorCode::Internal` for a panic. (A record whose `persist` failed is not retried:
//! the session and the settings are whole documents, and the next event writes them again.)

mod audit;
mod confirm;

use std::any::Any;
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use emblem_domain::curtain::MAX_SELECTOR_CHARS;
use emblem_domain::tabs::lifecycle;
use emblem_domain::update::{UpdateFailure, UpdateStep};
use emblem_domain::{BrowserState, Event, Life, Pressure};
use emblem_primitives::{Clock, ErrorCode, Millis, ReplyId, SiteUrl, SpaceId, TabId, WindowId};
use emblem_store::Persisted;
use serde_json::Value;

use crate::agent_access::AgentGrant;
use crate::cmds::{
    Finished, MAX_LABEL_BYTES, ONLY_IN_A_TEST_WORLD, PickResult, UpdateReport, store_key_for,
};
use crate::command::{Access, Call, Surface};
use crate::ctx::{Ctx, CtxOutput};
use crate::effects::Effect;
use crate::error::EngineError;
use crate::ports::{Host, PickEnd, PipAnswer, Stopwatch, WebEngine, WebEvent};
use crate::registry::Registry;
use crate::reply::{Outcome, Wait};

/// What a waiting `agent.requestOrigin` asked the person (ADR-010 decision 4).
#[derive(Debug, Clone)]
struct OriginAsk {
    session: u64,
    origin: emblem_primitives::WebOrigin,
    level: crate::agent_access::OriginLevel,
}

/// The command that `on_web_event` hands every web event to, once the registry has it.
const WEB_EVENT_COMMAND: &str = "tab.webEvent";

/// The start of the message of every effect the engine refuses because it would give an
/// internal page a web view (R1 backstop). The commands never ask for one, so a refusal is a
/// bug in a command: a test harness looks for this text in `Engine::last_effect_errors` and
/// fails, so the backstop cannot hide a regression.
pub const INTERNAL_PAGE_REFUSED: &str = "refused: an internal page has no web view";

/// The start of the message of every effect the engine refuses because a reading view
/// (`Effect::CreateReaderView`) would be made for a tab that is not a reader tab, or for one that
/// is `Life::Internal`. The commands never ask; a test harness looks for this text like it does for
/// `INTERNAL_PAGE_REFUSED`.
pub const READER_VIEW_REFUSED: &str = "refused: a reading view is for a reader tab only";

/// The internal command that `on_web_event` runs on the page's text when it answers a
/// `Wait::Reader`, and whose answer is the reply's.
const READER_FINISH_COMMAND: &str = "reader.finish";

/// The internal command that `on_web_event` runs when the page (or the timer) answers a
/// `Wait::Pick`, and whose answer is the reply's.
const PICK_FINISH_COMMAND: &str = "curtain.finish";

/// The internal command that `on_web_event` runs when the page answers a `Wait::Pip`: it checks the
/// page is still the one asked, and its answer is the reply's (the engine's own requests drop it).
const PIP_FINISH_COMMAND: &str = "pip.finish";

/// The internal command `float_on_leave` runs: after a call that moved the selection off a tab, with
/// the flag on, it asks that tab's page to start floating its video.
const PIP_LEAVE_COMMAND: &str = "pip.leave";

/// The command that asks a page that left the screen what it holds (#114).
const ASK_LIVE_WORK_COMMAND: &str = "tab.askLiveWork";

/// The internal command that `on_web_event` runs when the app (or the timer) answers an update step
/// (`Wait::UpdateFeed`, `Wait::UpdateStage`): it moves the updater's state, and its answer is the
/// reply's (unless the step was silent).
const UPDATE_FINISH_COMMAND: &str = "update.finish";

/// The internal command the schedule's timer runs (`Wait::UpdateTick`): the daily check.
const UPDATE_CHECK_COMMAND: &str = "update.check";

/// The commands that put tabs to sleep (`cmds/tabs.rs`): the engine asks the web engine what floats
/// before each one chooses (`sync_floating`).
const SLEEPER_TICK: &str = "tabs.tick";
const SLEEPER_PRESSURE: &str = "tabs.memoryPressure";
const SLEEPER_PRESSURE_FOR_TEST: &str = "tabs.pressureForTest";

/// A reply that waits for reading mode's page text, now answered with `text`: `reader.finish` is
/// run on it and its answer is the reply's.
struct ReaderAnswer {
    reply: ReplyId,
    tab: TabId,
    navs: u32,
    select: bool,
    text: String,
}

/// A reply that waits for an element pick, now answered with `result`: `curtain.finish` is run on
/// it and its answer is the reply's.
struct PickReply {
    reply: ReplyId,
    tab: TabId,
    result: PickResult,
}

/// A reply that waits for a picture-in-picture request, now answered with `answer` (one of five
/// words): `pip.finish` is run on it, and its answer is the reply's, unless the request was the
/// engine's own (`automatic`: nobody asked, so nobody is told).
struct PipReply {
    reply: ReplyId,
    tab: TabId,
    navs: u32,
    automatic: bool,
    answer: PipAnswer,
}

/// A reply that waits for an update step (a feed check or a staging), now ended as `finished` says:
/// `update.finish` is run on it, and its answer is the reply's, unless the step was `silent` (the
/// schedule or `auto_update` did it: nobody asked, so nobody is told).
struct UpdateAnswer {
    reply: ReplyId,
    silent: bool,
    finished: Finished,
}

/// What `resolve_waits` leaves for the engine to run: a reply whose answer is a command's.
enum Answer {
    /// A held agent call's element facts came (ADR-010 decision 5): `Engine::facts_arrived`.
    Facts(ReplyId, Result<String, String>),
    /// The person answered a held agent call's confirmation bar: `Engine::confirm_decided`.
    Confirm(ReplyId, bool),
    /// The app's authenticator answered for a held call on a high-risk site:
    /// `Engine::confirm_proved`.
    Proved(ReplyId, crate::Proof),
    Reader(ReaderAnswer),
    Pick(PickReply),
    Pip(PipReply),
    Update(UpdateAnswer),
    /// The schedule's timer fired: run the daily check.
    UpdateTick,
}

/// The most notes about held agent calls the engine keeps until the app takes them.
const MAX_AGENT_NOTES: usize = 64;

/// Does a window show the downloads page?
fn downloads_page_shown(state: &BrowserState) -> bool {
    state
        .window_views()
        .iter()
        .filter_map(|window| window.strip.selected_tab())
        .any(|t| {
            t.life == Life::Internal
                && t.url
                    .as_ref()
                    .and_then(emblem_domain::InternalPage::from_url)
                    == Some(emblem_domain::InternalPage::Downloads)
        })
}

/// The tab a call names: the first of the command's params whose type is a tab id (its schema says
/// so, so a download's `id` is not taken for one), or the tab a web event is about.
fn tab_of_call(spec: &crate::CommandSpec, id: &str, params: &Value) -> Option<TabId> {
    let tab = |value: Option<&Value>| value.and_then(Value::as_u64).map(TabId);
    if id == WEB_EVENT_COMMAND {
        let event = params.get("event")?;
        return tab(event.get("tab")).or_else(|| tab(event.get("opener")));
    }
    spec.tab_params()
        .iter()
        .find_map(|name| tab(params.get(name)))
}

/// The registry, the state and the replies still owed. See the module docs for what `execute`
/// does.
pub struct Engine {
    registry: Registry,
    state: BrowserState,
    clock: Arc<dyn Clock>,
    /// The replies that have not been answered, with what each waits for. A reply leaves this
    /// map when it is resolved, so an answer that comes twice resolves once.
    waits: BTreeMap<ReplyId, Wait>,
    /// Bounded per-tab snapshot cache (512 KiB/tab, 8 MiB engine-wide, R1) for `since` diffs.
    agent_snapshots: crate::cmds::SnapshotCache,
    /// Bounded per-tab console + network diagnostic caches (512 KiB/tab, 8 MiB engine-wide, R1).
    agent_diag: crate::cmds::AgentDiagCache,
    /// Monotonic host-side sequence number for `agent.snapshot` ids (`s1`, `s2`, …).
    next_agent_snapshot_seq: u32,
    /// The last agent session id handed out (ADR-010 decision 3): the next approval gets one more,
    /// so ids are never 0 (a test world's) and never repeat within a run, across profiles too.
    last_agent_session: u64,
    /// The origins each live agent session holds (ADR-010 decision 4), by session id: memory only,
    /// never stored (R4). Dropped when the app says the session ended (`end_agent_session`), on a
    /// profile switch, and when Agent access goes off on the real profile.
    agent_origins: BTreeMap<u64, crate::agent_access::SessionOrigins>,
    /// The spaces each live agent session may use (ADR-010 decision 4, MCP 3d-ii), by session id:
    /// the profile's Agent Space, and the person's spaces the person turned on in the approval
    /// sheet. Memory only, set once when the person approves (`AgentSessionDecided`) and never
    /// widened after; dropped with the session's origins. A session the engine holds no scope for
    /// may use no space.
    agent_scopes: BTreeMap<u64, BTreeSet<SpaceId>>,
    /// Each live agent session's call rate (ADR-011 decision 2), by session id: memory only,
    /// dropped with the session's origins.
    agent_rates: BTreeMap<u64, crate::agent_access::CallRate>,
    /// The tabs agent sessions work in, so that the sleeper leaves them alone.
    agent_tabs: crate::agent_access::AgentTabs,
    /// The calls of agent sessions that may still be changing a page, and whose they are: a fill
    /// takes seconds. The session's end stops them (ADR-010 decision 3).
    agent_running: BTreeMap<ReplyId, u64>,
    /// What each waiting `agent.requestOrigin` asked (`Wait::AgentOrigin`): the session, the
    /// origin and the level the person is shown. Read from the command's `Effect::AskAgentOrigin`
    /// when it commits, and gone with its wait.
    origin_asks: BTreeMap<ReplyId, OriginAsk>,
    /// The agent calls held for the person, or whose element facts are being read (ADR-010
    /// decision 5, `confirm`), by the reply of the stage each is in.
    held: BTreeMap<ReplyId, confirm::Held>,
    /// The reply a stage of a held call (or the held call, once it runs and waits on the page)
    /// answers through: the caller's own. `deliver` follows it.
    relay: BTreeMap<ReplyId, ReplyId>,
    /// Lines for the app's log about held agent calls (the recheck after **Allow**), no values:
    /// the app takes them after each call (`take_agent_notes`). At most `MAX_AGENT_NOTES`.
    agent_notes: Vec<String>,
    /// The agent activity log's bookkeeping (ADR-010 decision 8, `audit`).
    audit: audit::Audit,
    /// What the web engine refused during the latest `execute`.
    effect_errors: Vec<EngineError>,
    /// The last `Effect::WatchDownloads` sent: is the downloads page on screen?
    watching_downloads: bool,
    /// Was the flag `web_inspector` on after the last call? When it goes off, `InspectorOff`.
    inspector_flag: bool,
    /// The clock that bounds the work a page decides the size of (reading mode), if the app gave
    /// one (`with_stopwatch`).
    stopwatch: Option<Arc<dyn Stopwatch>>,
}

impl Engine {
    /// An engine over `registry` that starts from `state`. `clock` is read once per call, for
    /// `Ctx::now`.
    pub fn new(registry: Registry, state: BrowserState, clock: Arc<dyn Clock>) -> Engine {
        let inspector_flag = state.settings.flags.web_inspector;
        Engine {
            registry,
            state,
            clock,
            waits: BTreeMap::new(),
            agent_snapshots: crate::cmds::SnapshotCache::default(),
            agent_diag: crate::cmds::AgentDiagCache::default(),
            next_agent_snapshot_seq: 0,
            last_agent_session: 0,
            agent_origins: BTreeMap::new(),
            agent_scopes: BTreeMap::new(),
            agent_rates: BTreeMap::new(),
            agent_tabs: crate::agent_access::AgentTabs::default(),
            agent_running: BTreeMap::new(),
            origin_asks: BTreeMap::new(),
            held: BTreeMap::new(),
            relay: BTreeMap::new(),
            agent_notes: Vec::new(),
            audit: audit::Audit::default(),
            effect_errors: Vec::new(),
            watching_downloads: false,
            inspector_flag,
            stopwatch: None,
        }
    }

    /// The engine with `stopwatch` as the clock for the work a page decides the size of: reading
    /// mode's extraction is given a quarter of a second by it (`Ctx::budget`). The app passes one
    /// backed by a real `Instant`; without it only the size caps bound that work.
    pub fn with_stopwatch(mut self, stopwatch: Arc<dyn Stopwatch>) -> Engine {
        self.stopwatch = Some(stopwatch);
        self
    }

    /// Runs the command `id` for `call` and returns its answer, or why it did not run (see the
    /// module docs for the order). An `Outcome::Pending(reply)` is answered later through
    /// `Host::reply`, by `on_web_event`.
    pub fn execute(
        &mut self,
        id: &str,
        params: Value,
        call: Call,
        web: &mut dyn WebEngine,
        host: &mut dyn Host,
    ) -> Result<Outcome<Value>, EngineError> {
        self.effect_errors.clear();
        // ADR-010 decision 8: a call of a session the person approved is recorded, with how it
        // went (`audit`).
        let Some(record) = self.audit_call_begins(id, &params, &call) else {
            return self.run_command(id, params, call, web, host);
        };
        let grant = call.agent().copied();
        let out = self.run_command(id, params, call, web, host);
        self.audit_call_returned(record, grant, &out, host);
        out
    }

    /// `execute` without clearing `effect_errors` first (`on_web_event` has already put the
    /// failures of its own replies there).
    fn run_command(
        &mut self,
        id: &str,
        params: Value,
        call: Call,
        web: &mut dyn WebEngine,
        host: &mut dyn Host,
    ) -> Result<Outcome<Value>, EngineError> {
        self.run_command_as(id, params, call, false, web, host)
    }

    /// `run_command`; `confirmed`: a held agent call the person allowed (ADR-010 decision 5,
    /// `confirm`), which passes the consequential gate once. Every other gate runs again.
    ///
    /// **Several windows (#29).** A command about a tab of a window that is not in front runs for
    /// that window (`BrowserState::act_for`): the state's own fields are that window's while it runs
    /// and while its events and effects are carried out. The window in front stays in front, unless
    /// the command itself opened, closed or focused one.
    fn run_command_as(
        &mut self,
        id: &str,
        params: Value,
        call: Call,
        confirmed: bool,
        web: &mut dyn WebEngine,
        host: &mut dyn Host,
    ) -> Result<Outcome<Value>, EngineError> {
        let elsewhere = self.window_of_call(id, &params, &call);
        let here = self.state.windows.current();
        let acting = elsewhere.is_some_and(|window| self.state.act_for(window));
        let out = self.run_command_here(id, params, call, confirmed, web, host);
        if acting && elsewhere == Some(self.state.windows.current()) {
            self.state.act_back(here);
        }
        out
    }

    /// The window a call is about when that is not the state's current one: the one that holds the
    /// tab it names. For a new tab of an agent session, the one that has tabs of the space it opens
    /// in, so a session's tabs stay together. `None` with one window, at the cost of one check.
    fn window_of_call(&self, id: &str, params: &Value, call: &Call) -> Option<WindowId> {
        if !self.state.windows.several() {
            return None;
        }
        let window = if id == "tab.new" && call.agent().is_some() {
            let agent = self.state.spaces.agent_space()?.id;
            let views = self.state.window_views();
            let shows = views.iter().find(|w| w.space == agent);
            let holds = || {
                views
                    .iter()
                    .find(|w| w.parked.get(&agent).is_some_and(|s| !s.tabs.is_empty()))
            };
            shows.or_else(holds)?.id
        } else {
            let tab = tab_of_call(self.registry.get(id)?, id, params)?;
            self.state.window_of(tab)?
        };
        (window != self.state.windows.current()).then_some(window)
    }

    /// `run_command_as`, for the window the state's own fields belong to.
    fn run_command_here(
        &mut self,
        id: &str,
        params: Value,
        call: Call,
        confirmed: bool,
        web: &mut dyn WebEngine,
        host: &mut dyn Host,
    ) -> Result<Outcome<Value>, EngineError> {
        let not_found = || EngineError::new(ErrorCode::NotFound, format!("no command `{id}`"));
        // ADR-011 decision 2: an approved session makes at most 20 calls a second and 600 a
        // minute, by the engine's clock. A held call the person allowed is the same call, not
        // another; a plain script call is never counted.
        if !confirmed
            && call.surface() == Surface::Script
            && let Some(grant) = call.agent()
            && !self
                .agent_rates
                .entry(grant.session())
                .or_default()
                .admit(self.clock.now().0)
        {
            self.audit.refused = true;
            return Err(EngineError::new(
                ErrorCode::Unavailable,
                crate::cmds::AGENT_TOO_MANY_CALLS,
            ));
        }
        if let Err(refused) = self.gates(id, &params, &call) {
            self.audit.refused = true;
            return Err(refused);
        }

        // `available`, the params reader and `run` are the command's own code, each under the
        // guard. They see the state through a shared borrow only, so a panic cannot leave it half
        // changed; the ctx and everything it collected are dropped with the unwind.
        let stage = Cell::new("available");
        let panicked = |stage: &str, payload: &(dyn std::any::Any + Send)| {
            EngineError::new(
                ErrorCode::Internal,
                format!(
                    "command `{id}` panicked in {stage}: {}",
                    panic_message(payload)
                ),
            )
        };
        let spec = self.registry.get(id).ok_or_else(not_found)?;
        let checked = catch_unwind(AssertUnwindSafe(|| -> Result<(), EngineError> {
            spec.is_available(&self.state)?;
            stage.set("check_params");
            spec.check_params(&params)
        }));
        match checked {
            Ok(Ok(())) => {}
            Ok(Err(e)) => return Err(e),
            Err(payload) => return Err(panicked(stage.get(), payload.as_ref())),
        }

        // #183: the page stands still while its own question waits. A click sent now would be made
        // when the question is answered, long after its caller was told "timed out".
        if call.surface() == Surface::Script
            && crate::cmds::NEEDS_A_RUNNING_PAGE.contains(&id)
            && confirm::tab_param(&params).is_some_and(|tab| match call.agent() {
                Some(grant) => self.session_tab(grant, tab).is_some_and(asks_a_question),
                None => self.page_asks(tab),
            })
        {
            self.audit.refused = true;
            return Err(question_waits());
        }

        // ADR-010 decision 5, after the mode and the origin grant: an approved session's
        // consequential call is held for the person (`confirm`), decided from what Emblem reads in
        // the page. On the real profile and for a test world's approved session alike; a plain
        // script call (no grant) never is.
        if !confirmed
            && call.surface() == Surface::Script
            && let Some(grant) = call.agent().copied()
        {
            // ADR-011 decision 2: one ask at a time per session. An origin ask while another ask
            // of the session waits is refused at once, never queued.
            if id == "agent.requestOrigin" && self.ask_waiting(grant.session()) {
                self.audit.refused = true;
                return Err(EngineError::new(
                    ErrorCode::Unavailable,
                    crate::cmds::AGENT_ASK_WAITING,
                ));
            }
            match self.hold_if_consequential(id, &params, grant, web, host) {
                Some(Ok(held)) => return Ok(held),
                Some(Err(refused)) => {
                    self.audit.refused = true;
                    return Err(refused);
                }
                None => {}
            }
        }

        // Before the sleeper chooses, the web engine is asked what floats (see `sync_floating`),
        // and only for a call that is going to run (Task 14 M-5): a refused one leaves no trace.
        let now = self.clock.now();
        self.sync_floating(id, &params, now, web, host);
        let spec = self.registry.get(id).ok_or_else(not_found)?;

        // An agent session's call keeps its params for `saw_tab`, after the run took them.
        let agent_params = call.agent().is_some().then(|| params.clone());
        stage.set("run");
        let ran = catch_unwind(AssertUnwindSafe(
            || -> Result<(Outcome<Value>, CtxOutput), EngineError> {
                let mut ctx = Ctx::new(&self.state, now, call.surface(), self.state.ids.clone())
                    .with_stopwatch(self.stopwatch.clone())
                    .with_caps(web.capabilities())
                    .with_agent_diag(&self.agent_diag)
                    .with_agent_tabs(&self.agent_tabs)
                    .with_agent(
                        call.agent().copied(),
                        call.agent()
                            .and_then(|g| self.agent_origins.get(&g.session())),
                        call.agent()
                            .and_then(|g| self.agent_scopes.get(&g.session())),
                    );
                let outcome = (spec.run)(&mut ctx, params)?;
                Ok((outcome, ctx.finish()))
            },
        ));
        let (outcome, out) = match ran {
            Ok(Ok(done)) => done,
            Ok(Err(e)) => return Err(e),
            Err(payload) => return Err(panicked(stage.get(), payload.as_ref())),
        };
        // A reply nobody registered would never be answered. It is a bug in the command, and an
        // error value (not an assert, which would take the app down) says so in every build.
        if let Outcome::Pending(reply) = &outcome
            && !out.pendings.iter().any(|(r, _)| r == reply)
        {
            return Err(EngineError::new(
                ErrorCode::Internal,
                format!(
                    "command `{id}` returned Pending({}) without registering it",
                    reply.0
                ),
            ));
        }

        // ADR-010 decision 4: what an origin ask asked stays with its wait; decision 8: what the
        // approval sheet shows waits for the person's answer, for the log's `began` record.
        for effect in &out.effects {
            match effect {
                Effect::AskAgentOrigin {
                    reply,
                    session,
                    origin,
                    level,
                    ..
                } => {
                    self.origin_asks.insert(
                        *reply,
                        OriginAsk {
                            session: *session,
                            origin: origin.clone(),
                            level: *level,
                        },
                    );
                }
                Effect::AskAgentSession {
                    reply,
                    client,
                    version,
                    peer,
                    ..
                } => self.audit_asked(*reply, client, version, peer.as_ref()),
                _ => {}
            }
        }
        let before = self.state.strip.selected;
        let on_screen = self.tabs_on_screen();
        self.commit(out, web, host);
        self.ask_what_left_the_screen(&on_screen, web, host);
        self.float_what_was_left(before, web, host);
        if let (Some(grant), Some(params)) = (call.agent(), agent_params.as_ref()) {
            self.saw_tab(grant, id, params, &outcome, now);
        }
        if let (Some(grant), Outcome::Pending(reply)) = (call.agent(), &outcome) {
            let waits = &self.waits;
            self.agent_running.retain(|r, _| waits.contains_key(r));
            if matches!(
                waits.get(reply),
                Some(Wait::AgentAct { .. } | Wait::AgentFillForm { .. })
            ) {
                self.agent_running.insert(*reply, grant.session());
            }
        }
        // ADR-015: Settings took Full access away: a session that had it asks like any other.
        if !self.state.settings.agent_full_access {
            for held in self.agent_origins.values_mut().filter(|o| o.full()) {
                held.set_full(false);
            }
        }
        // Agent access turned off on the real profile ends what every session held.
        if !self.state.world_is_test && !self.state.settings.agent_access {
            self.drop_agent_origins(web, host);
        }
        Ok(outcome)
    }

    /// The gates before a command's own code (the module docs' steps 1 to 3, and ADR-010's mode
    /// and origin checks for an agent session): an error here is a refusal (`audit`).
    fn gates(&self, id: &str, params: &Value, call: &Call) -> Result<(), EngineError> {
        let not_found = || EngineError::new(ErrorCode::NotFound, format!("no command `{id}`"));
        let spec = self.registry.get(id).ok_or_else(not_found)?;

        if !spec.surfaces().contains(call.surface()) {
            return Err(EngineError::new(
                ErrorCode::SurfaceDenied,
                format!(
                    "`{id}` is not available on the {} surface",
                    surface_name(call.surface())
                ),
            ));
        }
        if spec.access() == Access::Gesture && call.gesture().is_none() {
            return Err(EngineError::new(
                ErrorCode::GestureRequired,
                format!("`{id}` needs a user gesture"),
            ));
        }
        // ADR-010: an approved agent session on the real profile calls only what its mode
        // allows (an allow-list), checked here so no command can forget it. A test world is
        // ADR-009's and untouched, but for a session the person approved there (`agent.
        // requestSession {approval: true}`, the hand test of 3c-ii): it is held to its mode as
        // on the real profile, so a lowered mode shows.
        if self.state.world_is_test
            && call.surface() == Surface::Script
            && let Some(grant) = call.agent()
        {
            crate::agent_access::permits(grant, id)
                .map_err(|why| EngineError::new(ErrorCode::Unavailable, why))?;
            self.check_origin(grant, id, params)?;
        }
        if !self.state.world_is_test && call.surface() == Surface::Script {
            match call.agent() {
                // Agent access turned off ends what a session may do at once, whatever the app
                // still holds: the setting is the person's switch (ADR-010 decision 1).
                Some(_) if !self.state.settings.agent_access => {
                    return Err(EngineError::new(
                        ErrorCode::Unavailable,
                        crate::cmds::AGENT_TEST_WORLD_ONLY,
                    ));
                }
                Some(grant) => {
                    crate::agent_access::permits(grant, id)
                        .map_err(|why| EngineError::new(ErrorCode::Unavailable, why))?;
                    // ADR-010 decision 4: changing a page, or developer tools on it, also
                    // needs the page's origin granted to this session by the person.
                    self.check_origin(grant, id, params)?;
                }
                // With Agent access off, nothing here: the real profile is as before Phase
                // 3 (`agent.*` refused by its own `available`, the person's script socket
                // unchanged).
                None if self.state.settings.agent_access
                    && crate::agent_access::needs_session(
                        id,
                        self.state.settings.agent_access,
                        self.state.settings.script_socket,
                    ) =>
                {
                    return Err(EngineError::new(
                        ErrorCode::Unavailable,
                        crate::cmds::AGENT_NEEDS_SESSION,
                    ));
                }
                None => {}
            }
        }
        Ok(())
    }

    /// ADR-010 decision 4: may the approved session `grant` call `id` on its target tab's origin?
    /// A command that changes a page from inside it needs an `act` grant on it, developer tools a
    /// `dev` grant (`agent_access::origin_need`); the others need none. Every such command names
    /// its tab with `id` (a test checks the schemas). A private tab is no tab (R4), an internal page
    /// is never open, and a tab with no http(s) page has no origin to hold.
    fn check_origin(
        &self,
        grant: &AgentGrant,
        id: &str,
        params: &Value,
    ) -> Result<(), EngineError> {
        let Some(level) = crate::agent_access::origin_need(id) else {
            return Ok(());
        };
        let tab_id = params
            .get("id")
            .cloned()
            .and_then(|v| serde_json::from_value::<TabId>(v).ok())
            .ok_or_else(|| {
                EngineError::new(
                    ErrorCode::BadParams,
                    format!("`{id}` needs `id`, the tab it works on"),
                )
            })?;
        // A tab of a space outside the session's scope is no tab either (MCP 3d-ii), wherever it is.
        let tab = self
            .session_tab(grant, tab_id)
            .ok_or_else(|| EngineError::new(ErrorCode::NotFound, format!("no tab {}", tab_id.0)))?;
        let url = tab.url.as_ref();
        if url.is_some_and(SiteUrl::is_internal) {
            return Err(EngineError::new(
                ErrorCode::Unavailable,
                crate::cmds::AGENT_INTERNAL_PAGE,
            ));
        }
        let origin = url.and_then(SiteUrl::web_origin).ok_or_else(|| {
            EngineError::new(ErrorCode::Unavailable, crate::cmds::AGENT_NO_WEB_ORIGIN)
        })?;
        let allowed = match self.agent_origins.get(&grant.session()) {
            Some(held) => held.allows(grant.mode(), &origin, level),
            None => {
                crate::agent_access::SessionOrigins::default().allows(grant.mode(), &origin, level)
            }
        };
        if allowed {
            Ok(())
        } else {
            Err(EngineError::new(
                ErrorCode::Unavailable,
                crate::agent_access::missing_grant(id, &origin, level),
            ))
        }
    }

    /// The tab `id` as the agent session `grant` may see it (ADR-010 decision 4, MCP 3d-ii): open, not
    /// private, and in a strip of a space of the session's scope (the one on screen or another).
    fn session_tab(&self, grant: &AgentGrant, id: TabId) -> Option<&emblem_domain::Tab> {
        let scope = self.agent_scopes.get(&grant.session())?;
        let space = self.state.space_holding(id)?;
        if !scope.contains(&space) {
            return None;
        }
        self.state
            .strip_holding(id)
            .and_then(|strip| strip.get(id))
            .filter(|t| !t.private)
    }

    /// ADR-010 decision 4: the session `grant` read or navigated: the origin of the tab its call
    /// named (`id`; the selected tab when it names none), or opened (`tab.new`'s answer), goes in
    /// its `read` set. Asking for an origin is not reading it. Recorded after the
    /// call went through; a private tab never is. Gates nothing in 3d-i. The tab itself is one the
    /// session works in from now on (`AgentTabs`).
    fn saw_tab(
        &mut self,
        grant: &AgentGrant,
        id: &str,
        params: &Value,
        outcome: &Outcome<Value>,
        now: Millis,
    ) {
        if matches!(
            id,
            "agent.capabilities" | "agent.requestSession" | "agent.requestOrigin" | "window.probe"
        ) {
            return;
        }
        let named = match outcome {
            Outcome::Ready(answer) if id == "tab.new" => answer.get("id"),
            _ => params.get("id"),
        };
        let tab = match named {
            Some(v) => serde_json::from_value::<TabId>(v.clone())
                .ok()
                .and_then(|t| self.session_tab(grant, t)),
            None => self
                .state
                .strip
                .selected
                .and_then(|t| self.session_tab(grant, t)),
        };
        let Some(tab) = tab.filter(|t| !t.private) else {
            return;
        };
        let (tab, origin) = (tab.id, tab.url.as_ref().and_then(SiteUrl::web_origin));
        self.agent_tabs.worked(grant.session(), tab, now);
        let state = &self.state;
        self.agent_tabs.keep(|t| state.strip_holding(t).is_some());
        let Some(origin) = origin else {
            return;
        };
        self.agent_origins
            .entry(grant.session())
            .or_default()
            .saw(origin);
    }

    /// The agent session `session` ended (ADR-010 decision 4; the app says so when its script
    /// router reports the end: Stop, 30 minutes idle, Allow once spent, sleep or lock, a profile
    /// switch, Agent access off, its connection closed): the origins it held are dropped, and an
    /// `agent.requestOrigin` of it still waiting is answered `Unavailable`
    /// (`AGENT_ORIGIN_SESSION_ENDED`). Session ids never repeat, so nothing it held can ever apply
    /// again. An unknown session does nothing.
    pub fn end_agent_session(
        &mut self,
        session: u64,
        why: emblem_domain::agent_activity::SessionEnd,
        web: &mut dyn WebEngine,
        host: &mut dyn Host,
    ) {
        self.agent_origins.remove(&session);
        self.agent_scopes.remove(&session);
        self.agent_rates.remove(&session);
        self.agent_tabs.ended(session);
        // ADR-010 decision 5: a call of it still held is answered "session ended".
        self.end_held_of(session, host);
        self.stop_running_of(session, web, host);
        let doomed: Vec<ReplyId> = self
            .waits
            .iter()
            .filter(|(_, w)| matches!(w, Wait::AgentOrigin { session: s } if *s == session))
            .map(|(reply, _)| *reply)
            .collect();
        for reply in doomed {
            self.origin_asks.remove(&reply);
            self.fail_wait(
                reply,
                EngineError::new(
                    ErrorCode::Unavailable,
                    crate::cmds::AGENT_ORIGIN_SESSION_ENDED,
                ),
                host,
            );
        }
        // ADR-010 decision 8: its `ended` record, after what its end answered.
        self.audit_ended(session, why, host);
    }

    /// ADR-010 decision 3: the session's end cancels what it is still doing in a page. The page is
    /// told first, then the caller.
    fn stop_running_of(&mut self, session: u64, web: &mut dyn WebEngine, host: &mut dyn Host) {
        let running: Vec<ReplyId> = self
            .agent_running
            .iter()
            .filter(|(_, s)| **s == session)
            .map(|(reply, _)| *reply)
            .collect();
        for reply in running {
            self.agent_running.remove(&reply);
            let tab = match self.waits.get(&reply) {
                Some(Wait::AgentAct { tab, .. } | Wait::AgentFillForm { tab, .. }) => *tab,
                _ => continue,
            };
            self.run_effect_then(&Effect::AgentCancel { tab, reply }, None, web, host);
            // ADR-010 decision 8: a call the person allowed answers its caller's own reply.
            let outer = self.relay.get(&reply).copied().unwrap_or(reply);
            self.audit_decision(outer, emblem_domain::agent_activity::Decision::Stopped);
            self.fail_wait(
                reply,
                EngineError::new(ErrorCode::Unavailable, crate::cmds::AGENT_STOPPED),
                host,
            );
        }
    }

    /// Every session's origins go, and every origin ask still waiting is answered as for a session
    /// that ended (Agent access off on the real profile).
    fn drop_agent_origins(&mut self, web: &mut dyn WebEngine, host: &mut dyn Host) {
        let sessions: Vec<u64> = self
            .agent_origins
            .keys()
            .chain(self.agent_scopes.keys())
            .chain(self.agent_rates.keys())
            .copied()
            .chain(self.origin_asks.values().map(|a| a.session))
            .chain(self.held.values().map(confirm::Held::session))
            .chain(self.agent_running.values().copied())
            .collect();
        for session in sessions {
            self.end_agent_session(
                session,
                emblem_domain::agent_activity::SessionEnd::AccessOff,
                web,
                host,
            );
        }
        // A session that held nothing yet ends in the log too.
        self.audit_end_all(emblem_domain::agent_activity::SessionEnd::AccessOff, host);
        self.deny_agent_session_asks(host);
    }

    /// Settings › Agent access went off (ADR-010 decision 3): every `agent.requestSession` still
    /// waiting for the person is answered `Unavailable` (`AGENT_ACCESS_OFF`), as a denial (no
    /// session, no record), so the sheet's **Allow** can no longer make one. The engine calls it on
    /// the real profile when the setting is off; the app calls it when it sees the setting go from on
    /// to off, in any world (a test world's sheet approvals are not tied to the setting otherwise).
    /// Nothing waiting does nothing.
    pub fn deny_agent_session_asks(&mut self, host: &mut dyn Host) {
        let doomed: Vec<ReplyId> = self
            .waits
            .iter()
            .filter(|(_, w)| matches!(w, Wait::AgentSession { .. }))
            .map(|(reply, _)| *reply)
            .collect();
        for reply in doomed {
            self.audit_decided(reply, None, host);
            self.fail_wait(
                reply,
                EngineError::new(ErrorCode::Unavailable, crate::cmds::AGENT_ACCESS_OFF),
                host,
            );
        }
    }

    /// The spaces the agent session `session` may use (MCP 3d-ii), if the engine holds a scope for
    /// it (tests, and 3f's audit later).
    pub fn agent_scope_of(&self, session: u64) -> Option<&BTreeSet<SpaceId>> {
        self.agent_scopes.get(&session)
    }

    /// The person approved an agent session (`AgentSessionDecided`, MCP 3d-ii): the profile's
    /// Agent Space is made if it has none (`Event::SpaceAdded`, written to this profile's own store
    /// like any space; in a test world, the test world's), and the session's scope is set: the
    /// Agent Space, and of `chosen` the person's spaces that exist. `Err` when the profile has no
    /// Agent Space and no room for one (`AGENT_SPACE_NO_ROOM`): the approval then fails. The
    /// spaces of the scope, in the profile's order, for the answer.
    fn scope_new_session(
        &mut self,
        session: u64,
        chosen: &[SpaceId],
        host: &mut dyn Host,
    ) -> Result<Vec<crate::cmds::AgentSessionSpace>, EngineError> {
        let agent = match self.state.spaces.agent_space() {
            Some(space) => space.id,
            None => {
                if self.state.spaces.list().len() >= crate::cmds::MAX_SPACES {
                    return Err(EngineError::new(
                        ErrorCode::Unavailable,
                        crate::cmds::AGENT_SPACE_NO_ROOM,
                    ));
                }
                let space = self.state.spaces.new_agent_space();
                let id = space.id;
                self.apply_event(&Event::SpaceAdded { space }, host);
                id
            }
        };
        let scope: BTreeSet<SpaceId> = std::iter::once(agent)
            .chain(
                chosen
                    .iter()
                    .copied()
                    .filter(|id| self.state.spaces.get(*id).is_some()),
            )
            .collect();
        let named = self
            .state
            .spaces
            .list()
            .iter()
            .filter(|s| scope.contains(&s.id))
            .map(|s| crate::cmds::AgentSessionSpace {
                id: s.id,
                name: s.name.clone(),
                agent: s.agent,
            })
            .collect();
        self.agent_scopes.insert(session, scope);
        Ok(named)
    }

    /// The lines about held agent calls since the last take, oldest first (the app logs them):
    /// what the recheck after **Allow** found, by field names and error codes, never a value.
    pub fn take_agent_notes(&mut self) -> Vec<String> {
        std::mem::take(&mut self.agent_notes)
    }

    /// Keeps `note` for the app's log; past `MAX_AGENT_NOTES` untaken, the newest are dropped.
    fn note_agent(&mut self, note: String) {
        if self.agent_notes.len() < MAX_AGENT_NOTES {
            self.agent_notes.push(note);
        }
    }

    /// The origins the agent session `session` holds, if any (tests, and 3e/3f later).
    pub fn agent_origins_of(&self, session: u64) -> Option<&crate::agent_access::SessionOrigins> {
        self.agent_origins.get(&session)
    }

    /// The person's answer to the origin ask `reply` is a denial (or none came in time): the
    /// sentence names what was denied.
    fn origin_denied(&mut self, reply: ReplyId, host: &mut dyn Host) -> EngineError {
        let asked = self.origin_asks.remove(&reply);
        if let Some(a) = &asked {
            self.audit_origin(a.session, &a.origin, a.level, false, host);
        }
        let what = asked
            .map(|a| format!(" {} on {}", a.level.as_str(), a.origin))
            .unwrap_or_default();
        EngineError::new(
            ErrorCode::Unavailable,
            format!("{}{what}", crate::cmds::AGENT_ORIGIN_DENIED),
        )
    }

    /// Before the sleeper (`tabs.tick`, `tabs.memoryPressure`, `tabs.pressureForTest`) chooses which
    /// tabs to put to sleep, the web engine is asked which of its candidates float a video
    /// (`WebEngine::pip_active`, the native view's own state), because `Tab::pip` is only what the
    /// page's events said: a page can swallow the leave event (the flag stays on after the window
    /// closed: the tab would be kept awake for nothing), forge one (the flag goes off while the
    /// window is up: the sleeper would kill the video), float a video with its own controls (never
    /// known), and an answer can come after its timeout. What the web engine says wins: a floating
    /// tab is marked (`PipChanged {true}`) and is not slept, one that is not floating is cleared and
    /// may be; `None` leaves the flag as it is.
    ///
    /// **Bounded and idle-free:** it runs only for those three commands and only for a call that
    /// came from a surface the command allows, never on a timer or at idle; it asks only about
    /// `lifecycle::due_if_nothing_floated`, the tabs the sleeper would choose if nothing floated, for
    /// the pressure that call will use (at most the number of Background tabs with a view, and for
    /// the 30 s tick only the idle ones), each one property read of a live view: no script, no page
    /// event, no I/O.
    fn sync_floating(
        &mut self,
        id: &str,
        params: &Value,
        now: Millis,
        web: &mut dyn WebEngine,
        host: &mut dyn Host,
    ) {
        let pressure = match id {
            SLEEPER_TICK => self.state.pressure,
            SLEEPER_PRESSURE | SLEEPER_PRESSURE_FOR_TEST => {
                match params
                    .get("level")
                    .and_then(|l| serde_json::from_value::<Pressure>(l.clone()).ok())
                {
                    Some(level) => level,
                    None => return,
                }
            }
            _ => return,
        };
        let mut due = Vec::new();
        for window in self.state.window_views() {
            due.extend(lifecycle::due_if_nothing_floated(
                window.strip,
                now,
                &self.state.settings,
                pressure,
            ));
            // The tabs of the spaces that are not shown are slept by the same call: a floating video
            // there is kept the same way.
            for strip in window.parked.values() {
                due.extend(lifecycle::due_parked_if_nothing_floated(
                    strip,
                    now,
                    &self.state.settings,
                    pressure,
                ));
            }
        }
        for tab in due {
            // A port call like any other (R5): a panic in it is no answer.
            let Ok(Some(floats)) = guarded("WebEngine::pip_active", || web.pip_active(tab)) else {
                continue;
            };
            let believed = self
                .state
                .strip_holding(tab)
                .and_then(|strip| strip.get(tab))
                .is_some_and(|t| t.pip);
            if floats != believed {
                self.apply_event(
                    &Event::PipChanged {
                        tab,
                        active: floats,
                    },
                    host,
                );
            }
        }
    }

    /// The tabs whose pages are on screen: in each window the selected one, and the other page of its
    /// pair.
    fn tabs_on_screen(&self) -> Vec<TabId> {
        let split_on = self.state.settings.flags.split_view;
        self.state
            .window_views()
            .iter()
            .flat_map(|window| window.strip.on_screen(split_on).iter())
            .collect()
    }

    /// The call took pages of `before` off the screen, whatever way (another tab, another space, a
    /// pair taken apart, a move to a space that is not shown): each is asked once what it holds
    /// (`tab.askLiveWork`), since nobody types into a page they cannot see. Nothing at all without
    /// `Capabilities::live_work`, and for a tab whose view went with the call.
    fn ask_what_left_the_screen(
        &mut self,
        before: &[TabId],
        web: &mut dyn WebEngine,
        host: &mut dyn Host,
    ) {
        if self.registry.get(ASK_LIVE_WORK_COMMAND).is_none() {
            return;
        }
        for tab in before {
            let left = !self.state.on_screen(*tab)
                && self
                    .state
                    .strip_holding(*tab)
                    .and_then(|strip| strip.get(*tab))
                    .is_some_and(crate::cmds::can_be_asked);
            if left && web.capabilities().live_work {
                let params = serde_json::json!({ "tab": tab });
                // A refusal is not news: nobody asked for this.
                let _quiet =
                    self.run_command(ASK_LIVE_WORK_COMMAND, params, Call::internal(), web, host);
            }
        }
    }

    /// Step 11: the call moved the selection off the tab `before` to another one, and the person
    /// asked for `float_on_leave`: the tab that was left is asked to start floating its video
    /// (`pip.leave`, which says no for a tab that cannot, and never speaks). It is the tab switch
    /// itself that counts, however it came about (a key, a click, a new tab, a page that opened a
    /// window), and not the window losing the keyboard or another app coming forward, which move
    /// nothing here. One read of one flag per call that changed the selection, and nothing at all
    /// with the flag off: no effect, no timer, no pending reply.
    fn float_what_was_left(
        &mut self,
        before: Option<TabId>,
        web: &mut dyn WebEngine,
        host: &mut dyn Host,
    ) {
        let Some(left) = before.filter(|left| Some(*left) != self.state.strip.selected) else {
            return;
        };
        // Split view (#28): focus that moved to the other page of the pair left nothing; the page
        // is still on screen.
        if self.state.on_screen(left) {
            return;
        }
        // Reading mode is the same page seen another way: the reader tab takes the selection when
        // it opens, and the person did not leave the page. Nothing floats over the article they
        // asked to read. Every other move off the page (a tab, an internal page, a new tab) is
        // still leaving it.
        if self
            .state
            .strip
            .selected_tab()
            .is_some_and(|now| now.reader_source() == Some(left))
        {
            return;
        }
        if !self.state.settings.flags.float_on_leave
            || self.registry.get(PIP_LEAVE_COMMAND).is_none()
        {
            return;
        }
        // Its refusals (a tab that is gone, that cannot float) are not news:
        // the person did not ask, so there is nobody to tell.
        let params = serde_json::json!({ "tab": left });
        let _quiet = self.run_command(PIP_LEAVE_COMMAND, params, Call::internal(), web, host);
    }

    /// Something happened outside the engine (the web engine sent it, or the app, for a timer).
    ///
    /// First the pending replies it answers are resolved through `Host::reply` and forgotten:
    /// `EvalResult` and `ScreenshotDone` answer the `Wait::Eval` reply they name (an `EvalResult` for
    /// a `Wait::Reader` runs `reader.finish` on the page's text, and its answer is the reply's:
    /// `finish_reader`), `FindResult` the
    /// `Wait::Find` one, `LoadFinished` every `Wait::Loaded` and `Wait::AgentLoad` for that tab, `Committed` every
    /// `Wait::Find` for that tab with `Err(Unavailable)` (the page went), `ContentCrashed` every
    /// wait on that tab (`Loaded`, `Eval` or `Find`) with `Err(WebEngine, "page crashed")`, and `TimerFired` the reply it names (`Err`
    /// with `ErrorCode::Timeout` if it waited for something else, `Ok` if it was a
    /// `Wait::Timer`). An answer for a reply that is no longer pending (it came twice, or the
    /// other half of a load-or-timeout pair came second) is ignored.
    ///
    /// Then, if the registry has the internal command `tab.webEvent`, it runs with `{"event": e}`
    /// and `Call::internal()`, and its error (if any) is returned. Before the command exists the
    /// event only resolves pendings.
    pub fn on_web_event(
        &mut self,
        e: WebEvent,
        web: &mut dyn WebEngine,
        host: &mut dyn Host,
    ) -> Result<(), EngineError> {
        self.effect_errors.clear();
        match self.resolve_waits(&e, host) {
            Some(Answer::Facts(reply, value)) => self.facts_arrived(reply, value, web, host),
            Some(Answer::Confirm(reply, allowed)) => {
                self.confirm_decided(reply, allowed, web, host);
            }
            Some(Answer::Proved(reply, proof)) => self.confirm_proved(reply, proof, web, host),
            Some(Answer::Reader(answer)) => self.finish_reader(answer, web, host),
            Some(Answer::Pick(answer)) => self.finish_pick(answer, web, host),
            Some(Answer::Pip(answer)) => self.finish_pip(answer, web, host),
            Some(Answer::Update(answer)) => self.finish_update(answer, web, host),
            Some(Answer::UpdateTick) => self.run_update_check(web, host),
            None => {}
        }
        if self.registry.get(WEB_EVENT_COMMAND).is_none() {
            return Ok(());
        }
        let event = serde_json::to_value(&e).map_err(|err| {
            EngineError::new(ErrorCode::Internal, format!("web event is not JSON: {err}"))
        })?;
        let params = serde_json::json!({ "event": event });
        self.run_command(WEB_EVENT_COMMAND, params, Call::internal(), web, host)?;
        if let WebEvent::Dialog { tab, kind, .. } = &e
            && kind.stops_the_page()
        {
            self.question_came(*tab, web, host);
        }
        Ok(())
    }

    /// Does the page of `tab` stand still on its own question?
    fn page_asks(&self, tab: TabId) -> bool {
        self.state
            .strip_holding(tab)
            .and_then(|strip| strip.get(tab))
            .is_some_and(asks_a_question)
    }

    /// #183: the page of `tab` asked a question, and can't be read until it is answered. What waits
    /// on that page is answered now, with what is known: the timer would say "timed out" of a click
    /// that was made. What is left of an action is not done (`Effect::AgentCancel`), as at a
    /// session's end: after this answer nobody could stop it.
    fn question_came(&mut self, tab: TabId, web: &mut dyn WebEngine, host: &mut dyn Host) {
        if !self.page_asks(tab) {
            return; // answered at once, never shown
        }
        let cut_short: Vec<(ReplyId, Wait)> = self
            .waits
            .iter()
            .filter(|(_, w)| {
                matches!(
                    w,
                    Wait::AgentAct { tab: t, .. }
                        | Wait::AgentFillForm { tab: t, .. }
                        | Wait::AgentSnapshot { tab: t, .. }
                        | Wait::AgentFindRefs { tab: t, .. }
                        | Wait::AgentWaitFor { tab: t, .. }
                        | Wait::AgentFacts { tab: t }
                        if *t == tab
                )
            })
            .map(|(reply, w)| (*reply, *w))
            .collect();
        for (reply, wait) in cut_short {
            let answer = match wait {
                Wait::AgentAct { .. } => self.act_asked(tab),
                Wait::AgentFillForm { .. } => Err(EngineError::new(
                    ErrorCode::Unavailable,
                    crate::cmds::AGENT_FILL_ASKED,
                )),
                _ => Err(question_waits()),
            };
            if matches!(wait, Wait::AgentAct { .. } | Wait::AgentFillForm { .. }) {
                self.agent_running.remove(&reply);
                self.run_effect(&Effect::AgentCancel { tab, reply }, web, host);
            }
            self.waits.remove(&reply);
            self.deliver(host, reply, answer);
        }
    }

    /// The answer of an `agent.act` the page's question cut short: the page was not read.
    fn act_asked(&self, tab: TabId) -> Result<Value, EngineError> {
        let now = self.state.strip_holding(tab).and_then(|s| s.get(tab));
        serde_json::to_value(crate::cmds::AgentActOutput {
            summary: crate::cmds::AGENT_ACT_ASKED.to_owned(),
            is_trusted: false,
            snapshot_id: String::new(),
            diff: "(the page can't be read while its question waits)".to_owned(),
            changed: true,
            navigated: false,
            url: now
                .and_then(|t| t.url.as_ref())
                .map_or_else(String::new, |u| u.display_without_credentials()),
            loading: now.is_some_and(|t| t.loading),
            dialog_opened: true,
        })
        .map_err(|e| EngineError::new(ErrorCode::Internal, format!("act answer: {e}")))
    }

    /// The state as it is now. Read-only: only `execute` changes it.
    pub fn snapshot(&self) -> &BrowserState {
        &self.state
    }

    /// `snapshot` is the state as the window `id` has it until `look_back`: for the app, while it
    /// draws that window or tells it of a change. Nothing the person sees or keeps changes. The
    /// answer is what `look_back` takes; `None` when `snapshot` is that window's already.
    pub fn look_from(&mut self, id: WindowId) -> Option<WindowId> {
        let before = self.state.windows.current();
        self.state.act_for(id).then_some(before)
    }

    /// Ends the `look_from` that answered `before`.
    pub fn look_back(&mut self, before: Option<WindowId>) {
        if let Some(before) = before {
            self.state.act_back(before);
        }
    }

    /// `snapshot` is the front window's again, whatever a `look_from` left: for the app, between two
    /// turns, where nothing looks. One that never got its `look_back` (a draw that failed half way)
    /// would have the next command work in a window behind. Says whether there was one.
    pub fn look_ends(&mut self) -> bool {
        let left = self.state.windows.acting();
        self.state.stop_acting();
        left
    }

    /// Puts the state that `next` makes of the current one in its place: the browser has entered
    /// another profile (`Effect::SwitchProfile`, which the app answers by opening that profile's
    /// file and calling this with `BrowserState::enter_profile`). The engine reads nothing from a
    /// file and names no store type; the app builds the new state.
    ///
    /// What was pending for the tabs of the state that goes (a `tab.wait`, a find, a read, a pick, a
    /// floating request) is answered at once with `Unavailable`, "the profile changed": those tabs
    /// are gone and nothing would ever answer. What does not belong to a tab (the update check's
    /// timers, a timer) is kept. The downloads page's watch is turned off if it was on (the new
    /// state has no tab yet; the restore turns it on again if the person's selected tab is the
    /// downloads page). The web views of the old state were destroyed by the command that asked for
    /// the switch (`profile.switch`), so there is none to drop here.
    ///
    /// The web engine is told where the new profile's download ids end (`WebEngine::seed_download_ids`,
    /// one more than the largest in the installed state): it numbers new downloads from the profile
    /// it started in, and a lower number could land on one of this profile's rows.
    ///
    /// Run `session.restore` next, as the launch does (R1: it makes one view, the selected tab's).
    pub fn install_state(
        &mut self,
        next: impl FnOnce(BrowserState) -> BrowserState,
        web: &mut dyn WebEngine,
        host: &mut dyn Host,
    ) {
        self.effect_errors.clear();
        self.agent_snapshots.clear();
        self.agent_diag.clear();
        // ADR-010 decision 8: a call still held for the person is `stopped` in the log.
        self.held_calls_stopped();
        let doomed: Vec<ReplyId> = self
            .waits
            .iter()
            .filter(|(_, w)| {
                matches!(
                    w,
                    Wait::Loaded(_)
                        | Wait::Eval(_)
                        | Wait::AgentSnapshot { .. }
                        | Wait::AgentAct { .. }
                        | Wait::AgentFillForm { .. }
                        | Wait::AgentWaitFor { .. }
                        | Wait::AgentLoad { .. }
                        | Wait::AgentFindRefs { .. }
                        | Wait::AgentNetworkBody { .. }
                        | Wait::AgentPageShim { .. }
                        | Wait::AgentStorage { .. }
                        | Wait::AgentPageInfo { .. }
                        | Wait::Find(_)
                        | Wait::Pick(_)
                        | Wait::Reader { .. }
                        | Wait::Pip { .. }
                        // An ask for this profile is not one for the profile entered.
                        | Wait::AgentSession { .. }
                        | Wait::AgentOrigin { .. }
                        | Wait::AgentFacts { .. }
                        | Wait::AgentConfirm { .. }
                        | Wait::AgentProve { .. }
                )
            })
            .map(|(reply, _)| *reply)
            .collect();
        for reply in doomed {
            self.fail_wait(
                reply,
                EngineError::new(ErrorCode::Unavailable, "the profile changed"),
                host,
            );
        }
        // ADR-010: no agent session outlives its profile, nor what it was granted there; each
        // ends in the log now, in the profile it was approved in.
        self.audit_end_all(
            emblem_domain::agent_activity::SessionEnd::ProfileSwitch,
            host,
        );
        self.agent_origins.clear();
        self.agent_scopes.clear();
        self.agent_rates.clear();
        self.agent_tabs.clear();
        self.agent_running.clear();
        self.origin_asks.clear();
        // Every held call's stage was failed above (and answered its caller); nothing is left.
        self.held.clear();
        self.relay.clear();
        let old = std::mem::take(&mut self.state);
        self.state = next(old);
        // The web engine numbers new downloads from the profile it was started in: tell it where
        // this profile's own ids end, so a new download cannot take the id of one of its rows.
        let first_free = self.state.downloads.next_id().0;
        if let Err(panicked) = guarded("WebEngine::seed_download_ids", || {
            web.seed_download_ids(first_free);
        }) {
            self.effect_errors.push(panicked);
        }
        if self.watching_downloads {
            self.watching_downloads = false;
            self.run_effect(&Effect::WatchDownloads { on: false }, web, host);
        }
        self.watch_inspector_flag(web, host);
    }

    /// Is `id` a command of the registry at all (on any surface, available or not)? `execute` says
    /// `NotFound` for one that is not, before it reads the params, so a caller that holds the params
    /// as text (the script socket) can answer it without building them.
    pub fn knows(&self, id: &str) -> bool {
        self.registry.get(id).is_some()
    }

    /// The ids of the commands exposed on `surface`, in registration order. It is the list of
    /// what may be called there, whatever the state (`available` is only looked at by `execute`,
    /// which says why a command is off), with one exception: on a real world the `Script` list
    /// leaves out every command for test worlds only (the `*ForTest` ones, which `execute` would
    /// refuse with "only in a test world"), so a script is not told of what it cannot call. A test
    /// world lists them.
    pub fn list(&self, surface: Surface) -> Vec<&'static str> {
        let hide_test_commands = surface == Surface::Script && !self.state.world_is_test;
        self.registry
            .iter()
            .filter(|s| s.surfaces().contains(surface))
            .filter(|s| {
                !(hide_test_commands
                    && s.is_available(&self.state)
                        .err()
                        .is_some_and(|why| why.message == ONLY_IN_A_TEST_WORLD))
            })
            .map(|s| s.id())
            .collect()
    }

    /// What the ports got wrong during the latest `execute` or `on_web_event`, in the order it
    /// happened: an `ErrorCode::WebEngine` error for each effect the web engine refused, an
    /// `ErrorCode::Internal` one for each panic in `WebEngine::apply`, `Host::persist` or
    /// `Host::reply` (committed, port failed: see the module docs), and an `ErrorCode::Internal`
    /// one whose message starts with `INTERNAL_PAGE_REFUSED` for each effect the engine itself
    /// refused because it would give an internal page a web view (a bug in a command; the test
    /// harness fails on it). It is cleared at the start of each of those calls, so it holds one
    /// call's errors; a call that failed before it got to the ports leaves it empty.
    ///
    /// The workspace has no logging crate, so the app reads this after each call and logs it.
    pub fn last_effect_errors(&self) -> &[EngineError] {
        &self.effect_errors
    }

    /// Steps 7 to 9, for a command that ran: the output is applied in full.
    fn commit(&mut self, out: CtxOutput, web: &mut dyn WebEngine, host: &mut dyn Host) {
        let CtxOutput {
            events,
            effects,
            pendings,
            ids,
        } = out;
        // The ids the command took are used now that it succeeded.
        self.state.ids = ids;
        for e in &events {
            self.apply_event(e, host);
        }
        self.waits.extend(pendings);
        let mut effects = effects.iter().peekable();
        while let Some(effect) = effects.next() {
            // A `RestoreView` followed by the `Navigate` of the same tab (`tab.navigate` on the
            // selected sleeping tab): if the restore is refused, its fresh view is made at the
            // navigation's URL and that `Navigate` is not run (one load, of the new page).
            let then_navigate = match (effect, effects.peek()) {
                (Effect::RestoreView { tab }, Some(Effect::Navigate { tab: to, url }))
                    if tab == to =>
                {
                    Some(url)
                }
                _ => None,
            };
            if self.run_effect_then(effect, then_navigate, web, host) {
                effects.next();
            }
        }
        self.watch_downloads(web, host);
        self.watch_inspector_flag(web, host);
    }

    /// Sends `Effect::InspectorOff` when the flag `web_inspector` went off since the last call (a
    /// switch in Settings, a profile whose settings have it off): no view may keep its inspector
    /// or the developer extras that put "Inspect Element" in its menu (R6; P3e F1, PT-4).
    fn watch_inspector_flag(&mut self, web: &mut dyn WebEngine, host: &mut dyn Host) {
        let on = self.state.settings.flags.web_inspector;
        if self.inspector_flag && !on {
            self.run_effect(&Effect::InspectorOff, web, host);
        }
        self.inspector_flag = on;
    }

    /// Sends `Effect::WatchDownloads` when the downloads page came on screen (it is the selected
    /// tab) or left it, since the last one: progress is read only while it is shown.
    fn watch_downloads(&mut self, web: &mut dyn WebEngine, host: &mut dyn Host) {
        let on = downloads_page_shown(&self.state);
        if on != self.watching_downloads {
            self.watching_downloads = on;
            self.run_effect(&Effect::WatchDownloads { on }, web, host);
        }
    }

    /// The state changes first, then the store hears of it: the record is built from the state
    /// after the event (`Persisted::from_event`). A tab that is closed takes its waits with it
    /// (`NotFound`), and so does a tab that became an internal page (`TabLife Internal`:
    /// `Unavailable`, "the tab is an internal page now").
    fn apply_event(&mut self, e: &Event, host: &mut dyn Host) {
        self.state.apply(e);
        // The record the event leaves, and for a switch of space or a deleted space the session
        // too (`Persisted::companion`): the list first, so a reader of the file never sees a
        // session newer than the list it belongs to.
        let records = [
            Persisted::from_event(e, &self.state),
            Persisted::companion(e, &self.state),
        ];
        for record in records.into_iter().flatten() {
            if let Err(failed) = guarded("Host::persist", || host.persist(record)) {
                self.effect_errors.push(failed);
            }
        }
        if let Event::TabClosed(tab) = e {
            self.fail_waits_of(*tab, ErrorCode::NotFound, "tab closed", host);
        }
        // A pick that ended by a second ⇧⌘H answers the reply that still waits for it.
        if let Event::PickEnded { tab } = e {
            self.cancel_pick_waits_of(*tab, host);
        }
        // The picker lived in the view's page: a tab that lost its view has none.
        if let Event::TabLife { id, life, .. } = e
            && !life.has_view()
        {
            self.fail_pick_waits_of(*id, ErrorCode::NotFound, "the page's view is gone", host);
            self.fail_pip_waits_of(*id, ErrorCode::NotFound, "the page's view is gone", host);
            // So did whatever the page was asked (a save, its text, a screenshot): nothing will
            // answer, and a save's completion that comes after writes nothing (P3e F1, PT-3). An
            // internal page's are failed below, with its own words.
            if *life != Life::Internal {
                self.fail_eval_waits_of(*id, ErrorCode::NotFound, "the page's view is gone", host);
            }
        }
        // A tab that becomes an internal page has no web page left to load or to read.
        if let Event::TabLife {
            id,
            life: Life::Internal,
            ..
        } = e
        {
            self.fail_waits_of(
                *id,
                ErrorCode::Unavailable,
                "the tab is an internal page now",
                host,
            );
        }
    }

    fn run_effect(&mut self, effect: &Effect, web: &mut dyn WebEngine, host: &mut dyn Host) {
        self.run_effect_then(effect, None, web, host);
    }

    /// `run_effect`, for an effect that `then_navigate` (the URL of the `Navigate` that comes next
    /// for the same tab) may be folded into: true when it was (a refused `RestoreView` whose fresh
    /// view was made at that URL), so the caller skips that `Navigate`.
    fn run_effect_then(
        &mut self,
        effect: &Effect,
        then_navigate: Option<&SiteUrl>,
        web: &mut dyn WebEngine,
        host: &mut dyn Host,
    ) -> bool {
        // R1: an internal page never has a web view. The commands never ask for one; this is
        // the backstop, so a mistake is an effect error and not a view the state cannot see.
        if let Some(refused) = self.refused_for_internal(effect) {
            self.effect_failed(effect, refused, web, host);
            return false;
        }
        match guarded("WebEngine::apply", || web.apply(effect)) {
            Ok(Ok(made)) => {
                if let Some(surface) = made
                    && let Effect::CreateView { tab, .. }
                    | Effect::CreateReaderView { tab, .. }
                    | Effect::RestoreView { tab }
                    | Effect::AdoptView { tab, .. } = effect
                {
                    // The web engine made a view; the tab learns its surface the way the state
                    // learns everything, as an event. A tab that is not selected becomes
                    // Background when the event is applied (selection normalises `Active`).
                    let event = Event::TabLife {
                        id: *tab,
                        life: Life::Active,
                        surface: Some(surface),
                    };
                    self.apply_event(&event, host);
                    self.zoom_a_new_view(*tab, web, host);
                    self.mute_a_new_view(*tab, web, host);
                }
                // After the view, so the tab has one when it is marked: only a tab with a view
                // is loading.
                if let Some(tab) = starts_load(effect) {
                    self.apply_event(
                        &Event::TabLoading {
                            id: tab,
                            loading: true,
                        },
                        host,
                    );
                    // When it began: a clear of the history after this and before the page
                    // commits wins over the visit (`BrowserState::cleared_at`).
                    let at = self.clock.now();
                    self.apply_event(&Event::TabLoadBegan { id: tab, at }, host);
                }
            }
            Ok(Err(refused)) if refused.closed_by_page => {
                // The pop-up closed itself before it was adopted: so does its tab.
                if let Effect::AdoptView { tab, .. } = effect {
                    self.closed_by_page(*tab, web, host);
                }
            }
            Ok(Err(refused)) => {
                self.effect_failed(effect, EngineError::from(refused), web, host);
                self.adopt_refused(effect, web, host);
                return self.restore_refused(effect, then_navigate, web, host);
            }
            Err(panicked) => {
                self.effect_failed(effect, panicked, web, host);
                self.adopt_refused(effect, web, host);
                return self.restore_refused(effect, then_navigate, web, host);
            }
        }
        false
    }

    /// A view was just made for `tab`, and a view is made at actual size: it is given the level the
    /// tab belongs at (`cmds::level_for_new_view`: its site's, or the tab's own if it is private),
    /// and the state says what the view shows. Every path that makes a view comes through here (a
    /// new tab, a copy, a tab that woke, one that came back, a crashed page loaded again), so none
    /// of them can leave a zoomed site at actual size.
    fn zoom_a_new_view(&mut self, tab: TabId, web: &mut dyn WebEngine, host: &mut dyn Host) {
        let holding = self.state.strip_holding(tab);
        let Some(t) = holding.and_then(|strip| strip.get(tab)) else {
            return;
        };
        let level = crate::cmds::level_for_new_view(&self.state, t);
        if self.state.zoom.of_tab(tab) != level {
            self.apply_event(
                &Event::TabZoomed {
                    id: tab,
                    permille: level,
                },
                host,
            );
        }
        if level != emblem_domain::zoom::DEFAULT {
            self.run_effect(
                &Effect::SetPageZoom {
                    tab,
                    permille: level,
                },
                web,
                host,
            );
        }
    }

    /// A view was just made for `tab`, and a view is made heard: a muted tab's is silenced at once
    /// (#6), before its page has loaded. Every path that makes a view comes through here, as for
    /// `zoom_a_new_view`.
    fn mute_a_new_view(&mut self, tab: TabId, web: &mut dyn WebEngine, host: &mut dyn Host) {
        let holding = self.state.strip_holding(tab);
        let muted = holding.and_then(|s| s.get(tab)).is_some_and(|t| t.muted);
        if muted && web.capabilities().mute {
            self.run_effect(&Effect::SetMuted { tab, muted }, web, host);
        }
    }

    /// `Some` (an `Internal` error whose message starts with `INTERNAL_PAGE_REFUSED`) for an
    /// effect that would make, restore or drive a web view for an internal page: a tab that is
    /// `Life::Internal` or whose URL is `emblem://…`, or a load of an `emblem://` URL. A reader tab
    /// (`emblem://reader?tab=N`) is the one `emblem://` tab that has a web view: what drives its
    /// view is allowed, and `CreateReaderView` is refused (`READER_VIEW_REFUSED`) for any other
    /// tab.
    fn refused_for_internal(&self, effect: &Effect) -> Option<EngineError> {
        if let Effect::CreateReaderView { tab, .. } = effect {
            let reader = self
                .state
                .strip_holding(*tab)
                .and_then(|strip| strip.get(*tab))
                .is_some_and(|t| t.is_reader() && t.life != Life::Internal);
            return (!reader).then(|| {
                EngineError::new(
                    ErrorCode::Internal,
                    format!("{READER_VIEW_REFUSED}: tab {}", tab.0),
                )
            });
        }
        let (tab, url) = match effect {
            Effect::CreateView { tab, url, .. } => (*tab, url.as_ref()),
            Effect::Navigate { tab, url } => (*tab, Some(url)),
            Effect::RestoreView { tab }
            | Effect::AdoptView { tab, .. }
            | Effect::Reload { tab }
            | Effect::ReloadFromOrigin { tab }
            | Effect::Print { tab }
            | Effect::SavePage { tab, .. }
            | Effect::Inspect { tab, .. }
            | Effect::StopLoading { tab }
            | Effect::PauseMedia { tab }
            | Effect::SetMuted { tab, .. }
            | Effect::StopCapture { tab }
            | Effect::Back { tab }
            | Effect::Forward { tab }
            | Effect::Eval { tab, .. }
            | Effect::AgentSnapshot { tab, .. }
            | Effect::AgentAct { tab, .. }
            | Effect::AgentFillForm { tab, .. }
            | Effect::AgentWaitFor { tab, .. }
            | Effect::AgentFindRefs { tab, .. }
            | Effect::AgentScreenshot { tab, .. }
            | Effect::AgentNetworkBody { tab, .. }
            | Effect::AgentPageShim { tab, .. }
            | Effect::AgentStorage { tab, .. }
            | Effect::AgentElementFacts { tab, .. }
            | Effect::AgentCancel { tab, .. }
            | Effect::Screenshot { tab, .. }
            | Effect::Find { tab, .. }
            | Effect::FindEnd { tab }
            | Effect::StartPick { tab, .. }
            | Effect::EndPick { tab }
            | Effect::PictureInPicture { tab, .. }
            | Effect::AskLiveWork { tab, .. }
            | Effect::StartDownload { tab, .. }
            | Effect::KillContentForTest { tab } => (*tab, None),
            _ => return None,
        };
        let holding = self.state.strip_holding(tab);
        let internal_tab = holding.and_then(|strip| strip.get(tab)).is_some_and(|t| {
            t.life == Life::Internal
                || (t.url.as_ref().is_some_and(SiteUrl::is_internal) && !t.is_reader())
        });
        (internal_tab || url.is_some_and(SiteUrl::is_internal)).then(|| {
            EngineError::new(
                ErrorCode::Internal,
                format!("{INTERNAL_PAGE_REFUSED}: tab {}", tab.0),
            )
        })
    }

    /// A `RestoreView` that did not happen leaves its tab `Sleeping`, with no view. When that tab
    /// is on screen (the selected one, or its partner in split view) it would sit on screen with nothing in it, so it loads its URL in a
    /// fresh view instead (`CreateView`, which `run_effect` handles like any other: the surface
    /// becomes `Event::TabLife`, so the state and the web engine still agree). Only once: a
    /// refused `CreateView` is reported and the tab stays asleep.
    ///
    /// When the restore was to be followed by a `Navigate` of the tab (`then_navigate`), the fresh
    /// view is made at that URL instead, and the answer is true: the `Navigate` is folded in (the
    /// page loads once, and the old one not at all).
    fn restore_refused(
        &mut self,
        effect: &Effect,
        then_navigate: Option<&SiteUrl>,
        web: &mut dyn WebEngine,
        host: &mut dyn Host,
    ) -> bool {
        let Effect::RestoreView { tab } = effect else {
            return false;
        };
        // On screen: the selected tab, or its partner in split view (#28).
        if !self.state.on_screen(*tab) {
            return false;
        }
        let holding = self.state.strip_holding(*tab);
        let Some(t) = holding.and_then(|strip| strip.get(*tab)) else {
            return false;
        };
        if t.life != Life::Sleeping {
            return false;
        }
        let fresh = Effect::CreateView {
            tab: t.id,
            url: then_navigate.cloned().or_else(|| t.url.clone()),
            private: t.private,
            share_store_with: None,
            store: store_key_for(&self.state, t),
        };
        self.run_effect(&fresh, web, host);
        then_navigate.is_some()
    }

    /// The pending view of `tab` was closed by its own page before the engine adopted it: the
    /// tab goes too, exactly as if its page had closed it once adopted (`tab.webEvent` with
    /// `CloseRequested`, which closes a tab a page opened, selects and wakes its neighbour).
    fn closed_by_page(&mut self, tab: TabId, web: &mut dyn WebEngine, host: &mut dyn Host) {
        if self.registry.get(WEB_EVENT_COMMAND).is_none() {
            return;
        }
        let params = match serde_json::to_value(WebEvent::CloseRequested { tab }) {
            Ok(event) => serde_json::json!({ "event": event }),
            Err(_) => return,
        };
        if let Err(e) = self.run_command(WEB_EVENT_COMMAND, params, Call::internal(), web, host) {
            self.effect_errors.push(e);
        }
    }

    /// An `AdoptView` that did not happen (the pending view went with its opener's crash or
    /// close before the engine got to it) leaves a new tab with no view. It loads its URL in a
    /// fresh view instead (`CreateView`, on its opener's store: `Tab::opener`; a private tab whose
    /// opener has no store left gets a fresh private one, never the world's). Only once, like
    /// `restore_refused`. Not for a pending view its own page closed: `closed_by_page`.
    fn adopt_refused(&mut self, effect: &Effect, web: &mut dyn WebEngine, host: &mut dyn Host) {
        let Effect::AdoptView { tab, .. } = effect else {
            return;
        };
        let holding = self.state.strip_holding(*tab);
        let Some(t) = holding.and_then(|strip| strip.get(*tab)) else {
            return;
        };
        if t.life != Life::Record {
            return;
        }
        let fresh = Effect::CreateView {
            tab: t.id,
            url: t.url.clone(),
            private: t.private,
            share_store_with: t.opener,
            store: store_key_for(&self.state, t),
        };
        self.run_effect(&fresh, web, host);
    }

    /// An effect did not happen (refused, or the web engine panicked): keep the error, and fail
    /// the reply that only this effect could have answered, rather than leave the caller of a
    /// `Pending` waiting for ever.
    fn effect_failed(
        &mut self,
        effect: &Effect,
        error: EngineError,
        web: &mut dyn WebEngine,
        host: &mut dyn Host,
    ) {
        self.effect_errors.push(error.clone());
        self.update_effect_refused(effect, web, host);
        if let Some(reply) = self.unanswerable_reply(effect) {
            self.fail_wait(reply, error, host);
        }
        // A picker that could not start leaves no pick behind: its reply is failed above, and the
        // state must not keep it, or the next ⇧⌘H would "cancel" a pick that never ran.
        if let Effect::StartPick { tab, token } = effect
            && self
                .state
                .picks
                .get(tab)
                .is_some_and(|pick| pick.token == *token)
        {
            self.apply_event(&Event::PickEnded { tab: *tab }, host);
        }
    }

    /// The pending reply that a failed `effect` leaves without an answer, if there is one: an
    /// `Eval`, a `Screenshot`, a `SavePage` or a `Find` is answered by its page only, and a `Timer` is the reply's whole
    /// answer (`Wait::Timer`) or its timeout (`Wait::Loaded`), so a wait with no timer could
    /// hang.
    fn unanswerable_reply(&self, effect: &Effect) -> Option<ReplyId> {
        let (Effect::Eval { reply, .. }
        | Effect::AgentSnapshot { reply, .. }
        | Effect::AgentAct { reply, .. }
        | Effect::AgentFillForm { reply, .. }
        | Effect::AgentWaitFor { reply, .. }
        | Effect::AgentFindRefs { reply, .. }
        | Effect::AgentScreenshot { reply, .. }
        | Effect::AgentNetworkBody { reply, .. }
        | Effect::AgentPageShim { reply, .. }
        | Effect::AgentStorage { reply, .. }
        | Effect::AgentElementFacts { reply, .. }
        | Effect::Screenshot { reply, .. }
        | Effect::SavePage { reply, .. }
        | Effect::ClearData { reply, .. }
        | Effect::Find { reply, .. }
        | Effect::StartPick { token: reply, .. }
        | Effect::PictureInPicture { reply, .. }
        | Effect::Timer { reply, .. }) = effect
        else {
            return None;
        };
        self.waits.contains_key(reply).then_some(*reply)
    }

    /// `Host::reply`, guarded: a host that panics loses that one answer (the reply is resolved
    /// all the same) and the error is kept with the others.
    /// A stage of a held agent call answers its caller's reply instead (`relay`), and ends there.
    fn deliver(&mut self, host: &mut dyn Host, reply: ReplyId, answer: Result<Value, EngineError>) {
        let reply = match self.relay.remove(&reply) {
            Some(outer) => {
                self.held.remove(&reply);
                outer
            }
            None => reply,
        };
        self.audit_answer(reply, &answer, host);
        if let Err(failed) = guarded("Host::reply", || host.reply(reply, answer)) {
            self.effect_errors.push(failed);
        }
    }

    /// `answer`, where a stale ref also says why, with the page `tab` shows now: that page has no
    /// element of that name, so either it changed or the ref is from another page.
    pub(super) fn with_stale_reason<T>(
        &self,
        tab: TabId,
        answer: Result<T, EngineError>,
    ) -> Result<T, EngineError> {
        answer.map_err(|mut e| {
            if e.message == crate::cmds::STALE_REF_MESSAGE {
                let page = self
                    .state
                    .strip_holding(tab)
                    .and_then(|s| s.get(tab))
                    .and_then(|t| t.url.as_ref())
                    .map_or_else(String::new, |u| {
                        format!(" ({})", u.display_without_credentials())
                    });
                e.message = format!(
                    "{}. The page the tab shows now{page} does not have that element: the page changed, or the ref is from another page.",
                    e.message
                );
            }
            e
        })
    }

    /// Parses, caches, and optionally diffs (`since`) an `agent.snapshot` result (ADR-009 1b).
    fn finish_agent_snapshot(
        &mut self,
        tab: TabId,
        raw: &str,
        max_chars: usize,
        since: Option<u32>,
    ) -> Result<Value, EngineError> {
        let mut out = crate::cmds::parse_agent_snapshot_payload(raw, max_chars)?;
        self.next_agent_snapshot_seq = self.next_agent_snapshot_seq.saturating_add(1);
        let snap_id = format!("s{}", self.next_agent_snapshot_seq);
        out.snapshot_id = snap_id.clone();

        // Save full tree before applying `since` diff so subsequent diffs can target this snapshot.
        let prev_tree = since.and_then(|seq| {
            let want = format!("s{seq}");
            self.agent_snapshots.get(tab, &want).map(str::to_owned)
        });

        self.agent_snapshots.insert(tab, snap_id, out.tree.clone());

        if let Some(seq) = since {
            let Some(prev) = prev_tree else {
                return Err(EngineError::new(
                    ErrorCode::NotFound,
                    crate::cmds::STALE_SNAPSHOT_MESSAGE,
                ));
            };
            let (diff, changed, truncated) = crate::cmds::diff_trees(&prev, &out.tree, max_chars);
            out.tree = diff;
            out.since = Some(format!("s{seq}"));
            out.changed = Some(changed);
            out.truncated = truncated;
        }

        serde_json::to_value(out)
            .map_err(|e| EngineError::new(ErrorCode::Internal, format!("snapshot answer: {e}")))
    }

    /// Parses `{ act, snapshot }` from `Effect::AgentAct`, caches the post-action snapshot,
    /// computes a compact diff against the tab's prior cached snapshot, and returns
    /// `AgentActOutput` (ADR-009 Slice 1c).
    fn finish_agent_act(
        &mut self,
        tab: TabId,
        raw: &str,
        max_chars: usize,
    ) -> Result<Value, EngineError> {
        let (act, snap) = crate::cmds::parse_agent_act_payload(raw, max_chars)?;
        let prev = self.agent_snapshots.latest(tab).map(str::to_owned);

        self.next_agent_snapshot_seq = self.next_agent_snapshot_seq.saturating_add(1);
        let snap_id = format!("s{}", self.next_agent_snapshot_seq);
        self.agent_snapshots
            .insert(tab, snap_id.clone(), snap.tree.clone());

        let (diff, changed) = match prev {
            Some(prev_tree) => {
                let (d, ch, _) = crate::cmds::diff_trees(&prev_tree, &snap.tree, max_chars);
                (d, ch)
            }
            None => ("(no prior snapshot)".to_owned(), true),
        };

        // The page may have moved after the click was looked at and before the page was read.
        let moved = act.url_before.is_some_and(|before| {
            !before.is_empty()
                && !snap.url.is_empty()
                && before != snap.url
                && SiteUrl::parse(&before).ok() != SiteUrl::parse(&snap.url).ok()
        });
        let now = self.state.strip_holding(tab).and_then(|s| s.get(tab));
        let dialog_opened = now.is_some_and(|t| !t.dialogs.is_empty());
        let loading = act.loading || now.is_some_and(|t| t.loading);
        let out = crate::cmds::AgentActOutput {
            summary: act.summary,
            is_trusted: act.is_trusted,
            snapshot_id: snap_id,
            diff,
            changed,
            navigated: act.navigated || moved,
            url: snap.url,
            loading,
            dialog_opened,
        };
        serde_json::to_value(out)
            .map_err(|e| EngineError::new(ErrorCode::Internal, format!("act answer: {e}")))
    }

    fn finish_agent_fill_form(
        &mut self,
        tab: TabId,
        raw: &str,
        max_chars: usize,
    ) -> Result<Value, EngineError> {
        let (results, snap) = crate::cmds::parse_agent_fill_form_payload(raw, max_chars)?;
        let prev = self.agent_snapshots.latest(tab).map(str::to_owned);

        self.next_agent_snapshot_seq = self.next_agent_snapshot_seq.saturating_add(1);
        let snap_id = format!("s{}", self.next_agent_snapshot_seq);
        self.agent_snapshots
            .insert(tab, snap_id.clone(), snap.tree.clone());

        let (diff, changed) = match prev {
            Some(prev_tree) => {
                let (d, ch, _) = crate::cmds::diff_trees(&prev_tree, &snap.tree, max_chars);
                (d, ch)
            }
            None => ("(no prior snapshot)".to_owned(), true),
        };
        let out = crate::cmds::AgentFillFormOutput {
            results,
            snapshot_id: snap_id,
            diff,
            changed,
        };
        serde_json::to_value(out)
            .map_err(|e| EngineError::new(ErrorCode::Internal, format!("fillForm answer: {e}")))
    }

    /// Resolves every wait on `tab` (`Loaded`, `Eval`, `Find` or `Reader`) with an error: the tab is gone,
    /// or its page is, and nothing will answer them.
    /// Parses `{ request_body?, response_body?, truncated? }` from `Effect::AgentNetworkBody`,
    /// redacts token-looking strings, caps each body to `max_bytes`, and attaches the cached
    /// `NetworkEntry`.
    fn finish_agent_network_body(
        &self,
        tab: TabId,
        seq: u64,
        max_bytes: usize,
        raw: &str,
    ) -> Result<Value, EngineError> {
        let Some(entry) = self.agent_diag.network_request_by_seq(tab, seq) else {
            return Err(EngineError::new(
                ErrorCode::NotFound,
                format!("network request seq {seq} evicted or not found"),
            ));
        };
        let parsed: serde_json::Value = serde_json::from_str(raw).map_err(|e| {
            EngineError::new(
                ErrorCode::WebEngine,
                format!("malformed network body payload: {e}"),
            )
        })?;
        let mut truncated = parsed
            .get("truncated")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let redact_and_cap = |s: &str, truncated: &mut bool| -> String {
            let mut clean = emblem_primitives::redact::redact_tokens(s);
            if clean.len() > max_bytes {
                *truncated = true;
                let mut end = max_bytes;
                while end > 0 && !clean.is_char_boundary(end) {
                    end -= 1;
                }
                clean.truncate(end);
            }
            clean
        };
        let request_body = parsed
            .get("request_body")
            .and_then(Value::as_str)
            .map(|s| redact_and_cap(s, &mut truncated));
        let response_body = parsed
            .get("response_body")
            .and_then(Value::as_str)
            .map(|s| redact_and_cap(s, &mut truncated));
        let out = crate::cmds::AgentNetworkRequestOutput {
            request: entry,
            request_body,
            response_body,
            body_truncated: truncated,
        };
        serde_json::to_value(out)
            .map_err(|e| EngineError::new(ErrorCode::Internal, format!("networkRequest: {e}")))
    }

    /// Parses the JSON reply from `Effect::AgentPageShim` (Phase 2d), ingests any drained
    /// console + fetch/XHR entries into `self.agent_diag` (redacted on ingest), and returns
    /// `AgentEnableShimOutput` including tamper detection status.
    fn finish_agent_page_shim(&mut self, tab: TabId, raw: &str) -> Result<Value, EngineError> {
        let parsed: serde_json::Value = serde_json::from_str(raw).map_err(|e| {
            EngineError::new(
                ErrorCode::WebEngine,
                format!("malformed page shim payload: {e}"),
            )
        })?;
        let enabled = parsed
            .get("enabled")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let active = parsed
            .get("active")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let tampered = parsed
            .get("tampered")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let tampered_apis: Vec<String> = parsed
            .get("tampered_apis")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();

        let mut drained_console = 0_usize;
        if let Some(items) = parsed.get("console").and_then(Value::as_array) {
            for item in items {
                if let Ok(entry) = serde_json::from_value::<crate::cmds::ConsoleEntry>(item.clone())
                {
                    self.agent_diag.push_console(tab, entry);
                    drained_console += 1;
                }
            }
        }

        let mut drained_network = 0_usize;
        if let Some(items) = parsed.get("network").and_then(Value::as_array) {
            for item in items {
                let Some(id) = item.get("id").and_then(Value::as_str) else {
                    continue;
                };
                let entry = crate::cmds::NetworkEntry {
                    seq: 0,
                    id: id.to_owned(),
                    method: item
                        .get("method")
                        .and_then(Value::as_str)
                        .unwrap_or("GET")
                        .to_owned(),
                    url: item
                        .get("url")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    resource_type: item
                        .get("resource_type")
                        .and_then(Value::as_str)
                        .unwrap_or("Fetch")
                        .to_owned(),
                    status: item
                        .get("status")
                        .and_then(Value::as_u64)
                        .and_then(|n| u16::try_from(n).ok()),
                    status_text: item
                        .get("status_text")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    mime_type: item
                        .get("mime_type")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    request_headers: Vec::new(),
                    response_headers: item
                        .get("response_headers")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|pair| {
                                    let p = pair.as_array()?;
                                    Some((
                                        p.first()?.as_str()?.to_owned(),
                                        p.get(1)?.as_str()?.to_owned(),
                                    ))
                                })
                                .collect()
                        })
                        .unwrap_or_default(),
                    encoded_data_length: None,
                    duration_ms: item.get("duration_ms").and_then(Value::as_u64),
                    failed: item.get("failed").and_then(Value::as_bool).unwrap_or(false),
                    error_text: item
                        .get("error_text")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    blocked_reason: None,
                    cors_error: None,
                    from_cache: false,
                    started_ms: item.get("started_ms").and_then(Value::as_u64).unwrap_or(0),
                    source: "shim".to_owned(),
                    shim_request_body: item
                        .get("request_body")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    shim_response_body: item
                        .get("response_body")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                };
                self.agent_diag.upsert_network(tab, entry);
                drained_network += 1;
            }
        }

        let note = if active {
            "Opt-in page-world shim is active for this tab (test worlds only). Note: pages can detect patched globals (e.g. via Function.prototype.toString or property inspection)."
        } else {
            "Opt-in page-world shim is disabled for this tab."
        };
        let out = crate::cmds::AgentEnableShimOutput {
            enabled,
            active,
            tampered,
            tampered_apis,
            drained_console,
            drained_network,
            detectable_by_page: active,
            note: note.to_owned(),
        };
        serde_json::to_value(out)
            .map_err(|e| EngineError::new(ErrorCode::Internal, format!("enableShim: {e}")))
    }

    fn fail_waits_of(&mut self, tab: TabId, code: ErrorCode, why: &str, host: &mut dyn Host) {
        self.agent_snapshots.remove_tab(tab);
        self.agent_diag.remove_tab(tab);
        let doomed: Vec<ReplyId> = self
            .waits
            .iter()
            .filter(|(_, w)| {
                matches!(
                    w,
                    Wait::Loaded(t)
                        | Wait::AgentLoad { tab: t, .. }
                        | Wait::Eval(t)
                        | Wait::AgentSnapshot { tab: t, .. }
                        | Wait::AgentAct { tab: t, .. }
                        | Wait::AgentNetworkBody { tab: t, .. }
                        | Wait::AgentPageShim { tab: t }
                        | Wait::AgentStorage { tab: t, .. }
                        | Wait::AgentPageInfo { tab: t }
                        | Wait::AgentFacts { tab: t }
                        | Wait::Find(t)
                        | Wait::Pick(t)
                        | Wait::Reader { tab: t, .. }
                        | Wait::Pip { tab: t, .. }
                        if *t == tab
                )
            })
            .map(|(reply, _)| *reply)
            .collect();
        for reply in doomed {
            self.fail_wait(reply, EngineError::new(code, why), host);
        }
    }

    /// Ends the wait of `reply` and gives `error` to whoever asked: nobody, for the engine's own
    /// picture-in-picture request (`float_on_leave`: the person did not ask, so nothing is said and
    /// nothing is left in the host).
    fn fail_wait(&mut self, reply: ReplyId, error: EngineError, host: &mut dyn Host) {
        let silent = matches!(
            self.waits.remove(&reply),
            Some(Wait::Pip {
                automatic: true,
                ..
            })
        );
        if !silent {
            self.deliver(host, reply, Err(error));
        }
    }

    /// Ends every picture-in-picture wait on `tab` with an error (the page navigated, or its view
    /// went): the video the request was about went with it.
    fn fail_pip_waits_of(&mut self, tab: TabId, code: ErrorCode, why: &str, host: &mut dyn Host) {
        let doomed: Vec<ReplyId> = self
            .waits
            .iter()
            .filter(|(_, w)| matches!(w, Wait::Pip { tab: t, .. } if *t == tab))
            .map(|(reply, _)| *reply)
            .collect();
        for reply in doomed {
            self.fail_wait(reply, EngineError::new(code, why), host);
        }
    }

    /// Ends every `Eval` wait on `tab` with an error (its view went): a save, a read of the page or
    /// a screenshot that the page will not answer now.
    fn fail_eval_waits_of(&mut self, tab: TabId, code: ErrorCode, why: &str, host: &mut dyn Host) {
        let doomed: Vec<ReplyId> = self
            .waits
            .iter()
            .filter(|(_, w)| {
                matches!(
                    w,
                    Wait::Eval(t)
                        | Wait::AgentSnapshot { tab: t, .. }
                        | Wait::AgentAct { tab: t, .. }
                        | Wait::AgentFillForm { tab: t, .. }
                        | Wait::AgentWaitFor { tab: t, .. }
                        | Wait::AgentLoad { tab: t, .. }
                        | Wait::AgentFindRefs { tab: t, .. }
                        | Wait::AgentNetworkBody { tab: t, .. }
                        | Wait::AgentPageShim { tab: t }
                        | Wait::AgentStorage { tab: t, .. }
                        | Wait::AgentPageInfo { tab: t }
                        | Wait::AgentFacts { tab: t }
                        if *t == tab
                )
            })
            .map(|(reply, _)| *reply)
            .collect();
        for reply in doomed {
            self.fail_wait(reply, EngineError::new(code, why), host);
        }
    }

    /// Resolves every `Find` wait on `tab` with `Unavailable` (`why`): its page navigated.
    fn fail_find_waits_of(&mut self, tab: TabId, why: &str, host: &mut dyn Host) {
        let doomed: Vec<ReplyId> = self
            .waits
            .iter()
            .filter(|(_, w)| **w == Wait::Find(tab))
            .map(|(reply, _)| *reply)
            .collect();
        for reply in doomed {
            self.waits.remove(&reply);
            self.deliver(
                host,
                reply,
                Err(EngineError::new(ErrorCode::Unavailable, why)),
            );
        }
    }

    /// Resolves every `Pick` wait on `tab` with an error (the page navigated, or its view went):
    /// the picker is gone with the document.
    fn fail_pick_waits_of(&mut self, tab: TabId, code: ErrorCode, why: &str, host: &mut dyn Host) {
        let doomed: Vec<ReplyId> = self
            .waits
            .iter()
            .filter(|(_, w)| **w == Wait::Pick(tab))
            .map(|(reply, _)| *reply)
            .collect();
        for reply in doomed {
            self.waits.remove(&reply);
            self.deliver(host, reply, Err(EngineError::new(code, why)));
        }
    }

    /// Answers every `Pick` wait on `tab` that is still open as `cancelled`: the pick ended without
    /// the page or the timer saying so (⇧⌘H again). A wait the page's answer took is not here.
    fn cancel_pick_waits_of(&mut self, tab: TabId, host: &mut dyn Host) {
        let doomed: Vec<ReplyId> = self
            .waits
            .iter()
            .filter(|(_, w)| **w == Wait::Pick(tab))
            .map(|(reply, _)| *reply)
            .collect();
        for reply in doomed {
            self.waits.remove(&reply);
            self.deliver(
                host,
                reply,
                Ok(serde_json::json!({ "outcome": "cancelled" })),
            );
        }
    }

    /// Resolves the pending replies that `e` answers (see `on_web_event`). A `Wait::Reader` that
    /// the page answered with its text, and a `Wait::Pick` that the page or its timer answered, are
    /// not resolved here: they come back as an `Answer` for `finish_reader` or `finish_pick` (the
    /// page's text is not the reply's answer; a pick's answer is `curtain.finish`'s).
    fn resolve_waits(&mut self, e: &WebEvent, host: &mut dyn Host) -> Option<Answer> {
        match e {
            WebEvent::EvalResult { reply, value } => {
                if self
                    .take_wait(*reply, |w| matches!(w, Wait::AgentFacts { .. }))
                    .is_some()
                {
                    return Some(Answer::Facts(*reply, value.clone()));
                }
                if let Some(Wait::Reader { tab, navs, select }) =
                    self.take_wait(*reply, |w| matches!(w, Wait::Reader { .. }))
                {
                    return match value {
                        Ok(text) => Some(Answer::Reader(ReaderAnswer {
                            reply: *reply,
                            tab,
                            navs,
                            select,
                            text: text.clone(),
                        })),
                        Err(page_error) => {
                            let error = EngineError::new(ErrorCode::WebEngine, page_error.clone());
                            self.deliver(host, *reply, Err(error));
                            None
                        }
                    };
                }
                if let Some(Wait::AgentFillForm { tab, max_chars }) =
                    self.take_wait(*reply, |w| matches!(w, Wait::AgentFillForm { .. }))
                {
                    let answer = match value {
                        Ok(text) => {
                            let done = self.finish_agent_fill_form(tab, text, max_chars);
                            self.with_stale_reason(tab, done)
                        }
                        Err(page_error) => {
                            Err(EngineError::new(ErrorCode::WebEngine, page_error.clone()))
                        }
                    };
                    self.deliver(host, *reply, answer);
                    return None;
                }
                if let Some(Wait::AgentWaitFor { condition, .. }) =
                    self.take_wait(*reply, |w| matches!(w, Wait::AgentWaitFor { .. }))
                {
                    let answer = match value {
                        Ok(text) => crate::cmds::parse_agent_wait_for_payload(text, condition)
                            .and_then(|out| {
                                serde_json::to_value(out).map_err(|e| {
                                    EngineError::new(
                                        ErrorCode::Internal,
                                        format!("waitFor answer: {e}"),
                                    )
                                })
                            }),
                        Err(page_error) => {
                            Err(EngineError::new(ErrorCode::WebEngine, page_error.clone()))
                        }
                    };
                    self.deliver(host, *reply, answer);
                    return None;
                }
                if let Some(Wait::AgentPageInfo { .. }) =
                    self.take_wait(*reply, |w| matches!(w, Wait::AgentPageInfo { .. }))
                {
                    let answer = match value {
                        Ok(text) => serde_json::from_str::<crate::cmds::AgentPageInfoOutput>(text)
                            .map_err(|e| {
                                EngineError::new(
                                    ErrorCode::WebEngine,
                                    format!("malformed pageInfo payload: {e}"),
                                )
                            })
                            .map(crate::cmds::redact_page_info_output)
                            .and_then(|out| {
                                serde_json::to_value(out).map_err(|e| {
                                    EngineError::new(
                                        ErrorCode::Internal,
                                        format!("pageInfo answer: {e}"),
                                    )
                                })
                            }),
                        Err(page_error) => {
                            Err(EngineError::new(ErrorCode::WebEngine, page_error.clone()))
                        }
                    };
                    self.deliver(host, *reply, answer);
                    return None;
                }
                if let Some(Wait::AgentStorage { kind, .. }) =
                    self.take_wait(*reply, |w| matches!(w, Wait::AgentStorage { .. }))
                {
                    let answer = match value {
                        Ok(text) => serde_json::from_str::<crate::cmds::AgentStorageOutput>(text)
                            .map_err(|e| {
                                EngineError::new(
                                    ErrorCode::WebEngine,
                                    format!("malformed storage payload: {e}"),
                                )
                            })
                            .map(|mut out| {
                                out.kind = kind;
                                crate::cmds::redact_storage_output(out)
                            })
                            .and_then(|out| {
                                serde_json::to_value(out).map_err(|e| {
                                    EngineError::new(
                                        ErrorCode::Internal,
                                        format!("storage answer: {e}"),
                                    )
                                })
                            }),
                        Err(page_error) => {
                            Err(EngineError::new(ErrorCode::WebEngine, page_error.clone()))
                        }
                    };
                    self.deliver(host, *reply, answer);
                    return None;
                }
                if let Some(Wait::AgentPageShim { tab }) =
                    self.take_wait(*reply, |w| matches!(w, Wait::AgentPageShim { .. }))
                {
                    let answer = match value {
                        Ok(text) => self.finish_agent_page_shim(tab, text),
                        Err(page_error) => {
                            Err(EngineError::new(ErrorCode::WebEngine, page_error.clone()))
                        }
                    };
                    self.deliver(host, *reply, answer);
                    return None;
                }
                if let Some(Wait::AgentNetworkBody {
                    tab,
                    seq,
                    max_bytes,
                }) = self.take_wait(*reply, |w| matches!(w, Wait::AgentNetworkBody { .. }))
                {
                    let answer = match value {
                        Ok(text) => self.finish_agent_network_body(tab, seq, max_bytes, text),
                        Err(page_error) => {
                            Err(EngineError::new(ErrorCode::WebEngine, page_error.clone()))
                        }
                    };
                    self.deliver(host, *reply, answer);
                    return None;
                }
                if let Some(Wait::AgentFindRefs { max_results, .. }) =
                    self.take_wait(*reply, |w| matches!(w, Wait::AgentFindRefs { .. }))
                {
                    let answer = match value {
                        Ok(text) => crate::cmds::parse_agent_find_refs_payload(text, max_results)
                            .and_then(|out| {
                                serde_json::to_value(out).map_err(|e| {
                                    EngineError::new(
                                        ErrorCode::Internal,
                                        format!("findRefs answer: {e}"),
                                    )
                                })
                            }),
                        Err(page_error) => {
                            Err(EngineError::new(ErrorCode::WebEngine, page_error.clone()))
                        }
                    };
                    self.deliver(host, *reply, answer);
                    return None;
                }
                if let Some(Wait::AgentAct { tab, max_chars }) =
                    self.take_wait(*reply, |w| matches!(w, Wait::AgentAct { .. }))
                {
                    let answer = match value {
                        Ok(text) => {
                            let done = self.finish_agent_act(tab, text, max_chars);
                            self.with_stale_reason(tab, done)
                        }
                        Err(page_error) => {
                            Err(EngineError::new(ErrorCode::WebEngine, page_error.clone()))
                        }
                    };
                    self.deliver(host, *reply, answer);
                    return None;
                }
                if let Some(Wait::AgentSnapshot {
                    tab,
                    max_chars,
                    since,
                }) = self.take_wait(*reply, |w| matches!(w, Wait::AgentSnapshot { .. }))
                {
                    let answer = match value {
                        Ok(text) => {
                            let done = self.finish_agent_snapshot(tab, text, max_chars, since);
                            self.with_stale_reason(tab, done)
                        }
                        Err(page_error) => {
                            Err(EngineError::new(ErrorCode::WebEngine, page_error.clone()))
                        }
                    };
                    self.deliver(host, *reply, answer);
                    return None;
                }
                if self
                    .take_wait(*reply, |w| matches!(w, Wait::Eval(_)))
                    .is_some()
                {
                    // `page.text`'s answer: the text, or its first `MAX_PAGE_TEXT_UNITS` marked
                    // `truncated` (the script cut it one unit past the cap).
                    let answer = match value {
                        Ok(text) => Ok(crate::cmds::text_answer(text)),
                        Err(page_error) => {
                            Err(EngineError::new(ErrorCode::WebEngine, page_error.clone()))
                        }
                    };
                    self.deliver(host, *reply, answer);
                }
            }
            WebEvent::FindResult { reply, value } => {
                if self
                    .take_wait(*reply, |w| matches!(w, Wait::Find(_)))
                    .is_some()
                {
                    let answer = match value {
                        Ok(status) => serde_json::to_value(status).map_err(|e| {
                            EngineError::new(ErrorCode::Internal, format!("find answer: {e}"))
                        }),
                        Err(page_error) => {
                            Err(EngineError::new(ErrorCode::WebEngine, page_error.clone()))
                        }
                    };
                    self.deliver(host, *reply, answer);
                }
            }
            WebEvent::Picked {
                tab,
                token,
                selector,
                label,
            } => {
                if self.take_wait(*token, |w| w == Wait::Pick(*tab)).is_some() {
                    // Over the caps: refused here, so a page-sized string never goes on to be
                    // copied into the command's params or parsed.
                    let result =
                        if selector.len() > MAX_SELECTOR_CHARS || label.len() > MAX_LABEL_BYTES {
                            PickResult::TooLarge
                        } else {
                            PickResult::Chosen {
                                selector: selector.clone(),
                                label: label.clone(),
                            }
                        };
                    return Some(Answer::Pick(PickReply {
                        reply: *token,
                        tab: *tab,
                        result,
                    }));
                }
            }
            WebEvent::PickEnded { tab, token, why } => {
                if self.take_wait(*token, |w| w == Wait::Pick(*tab)).is_some() {
                    let result = match why {
                        PickEnd::Cancelled => PickResult::Cancelled,
                        PickEnd::NoSelector => PickResult::NoSelector,
                        PickEnd::Failed => PickResult::Failed,
                    };
                    return Some(Answer::Pick(PickReply {
                        reply: *token,
                        tab: *tab,
                        result,
                    }));
                }
            }
            WebEvent::PipResult { reply, answer } => {
                if let Some(Wait::Pip {
                    tab,
                    navs,
                    automatic,
                }) = self.take_wait(*reply, |w| matches!(w, Wait::Pip { .. }))
                {
                    return Some(Answer::Pip(PipReply {
                        reply: *reply,
                        tab,
                        navs,
                        automatic,
                        answer: *answer,
                    }));
                }
            }
            WebEvent::UpdateFeed { reply, feed, sig } => {
                if let Some(Wait::UpdateFeed { silent }) =
                    self.take_wait(*reply, |w| matches!(w, Wait::UpdateFeed { .. }))
                {
                    return Some(Answer::Update(UpdateAnswer {
                        reply: *reply,
                        silent,
                        finished: Finished::Feed {
                            feed: feed.clone(),
                            sig: sig.clone(),
                        },
                    }));
                }
            }
            WebEvent::UpdateStaged { reply, build } => {
                if let Some(Wait::UpdateStage { silent, .. }) =
                    self.take_wait(*reply, |w| matches!(w, Wait::UpdateStage { .. }))
                {
                    return Some(Answer::Update(UpdateAnswer {
                        reply: *reply,
                        silent,
                        finished: Finished::Staged { build: *build },
                    }));
                }
            }
            WebEvent::UpdateFailed { reply, why } => {
                let step_and_silent = match self.take_wait(*reply, |w| {
                    matches!(w, Wait::UpdateFeed { .. } | Wait::UpdateStage { .. })
                }) {
                    Some(Wait::UpdateFeed { silent }) => Some((UpdateStep::Check, silent)),
                    Some(Wait::UpdateStage { silent, .. }) => Some((UpdateStep::Download, silent)),
                    _ => None,
                };
                if let Some((step, silent)) = step_and_silent {
                    return Some(Answer::Update(UpdateAnswer {
                        reply: *reply,
                        silent,
                        finished: Finished::Failed { step, why: *why },
                    }));
                }
            }
            WebEvent::ScreenshotDone { reply, ok } => {
                if self
                    .take_wait(*reply, |w| matches!(w, Wait::Eval(_)))
                    .is_some()
                {
                    let answer = if *ok {
                        Ok(Value::Null)
                    } else {
                        Err(EngineError::new(ErrorCode::WebEngine, "screenshot failed"))
                    };
                    self.deliver(host, *reply, answer);
                }
            }
            // A save (`page.exportPdf`, `page.savePage` with a path) waits as `Wait::Eval(tab)`, as
            // a screenshot does: answered here, failed when its tab closes or crashes.
            WebEvent::PageSaved { reply, value } => {
                if self
                    .take_wait(*reply, |w| matches!(w, Wait::Eval(_)))
                    .is_some()
                {
                    let answer = match value {
                        Ok(bytes) => Ok(serde_json::json!({ "bytes": bytes })),
                        Err(why) => Err(EngineError::new(ErrorCode::WebEngine, why.clone())),
                    };
                    self.deliver(host, *reply, answer);
                }
            }
            WebEvent::DataCleared { reply, value } => {
                if self.take_wait(*reply, |w| w == Wait::DataCleared).is_some() {
                    let answer = match value {
                        Ok(()) => Ok(Value::Null),
                        Err(why) => Err(EngineError::new(ErrorCode::WebEngine, why.clone())),
                    };
                    self.deliver(host, *reply, answer);
                }
            }
            WebEvent::AgentSessionDecided {
                reply,
                approved,
                once,
                full,
                spaces,
            } => {
                if let Some(Wait::AgentSession { mode: asked }) =
                    self.take_wait(*reply, |w| matches!(w, Wait::AgentSession { .. }))
                {
                    let mut began = None;
                    let answer = match approved {
                        Some(chosen) => {
                            let session = self.last_agent_session.saturating_add(1);
                            self.last_agent_session = session;
                            let chosen = (*chosen).min(asked);
                            let mode = chosen.as_str();
                            // ADR-015: only while Settings allows it, and only for a session that
                            // lasts and may act.
                            let full = *full
                                && !*once
                                && chosen >= crate::agent_access::AgentMode::Act
                                && self.state.settings.agent_full_access;
                            self.scope_new_session(session, spaces, host)
                                .and_then(|scope| {
                                    if full {
                                        self.agent_origins
                                            .entry(session)
                                            .or_default()
                                            .set_full(true);
                                    }
                                    began = Some((
                                        session,
                                        mode,
                                        *once,
                                        full,
                                        scope.iter().map(|s| s.name.clone()).collect(),
                                    ));
                                    let answer = crate::cmds::AgentSessionAnswer {
                                        session,
                                        mode: mode.to_owned(),
                                        once: *once,
                                        full,
                                        spaces: scope,
                                    };
                                    serde_json::to_value(answer).map_err(|e| {
                                        EngineError::new(
                                            ErrorCode::Internal,
                                            format!("session: {e}"),
                                        )
                                    })
                                })
                        }
                        None => Err(agent_session_denied()),
                    };
                    // ADR-010 decision 8: the log's `began`, before the answer goes.
                    let began = began.filter(|_| answer.is_ok());
                    self.audit_decided(*reply, began, host);
                    self.deliver(host, *reply, answer);
                }
            }
            WebEvent::AgentOriginDecided { reply, allowed } => {
                if self
                    .take_wait(*reply, |w| matches!(w, Wait::AgentOrigin { .. }))
                    .is_some()
                {
                    let answer = if *allowed {
                        match self.origin_asks.remove(reply) {
                            Some(OriginAsk {
                                session,
                                origin,
                                level,
                            }) => {
                                let answer = crate::cmds::AgentOriginAnswer {
                                    origin: origin.to_string(),
                                    level,
                                    granted: true,
                                };
                                self.audit_origin(session, &origin, level, true, host);
                                self.agent_origins
                                    .entry(session)
                                    .or_default()
                                    .grant(origin, level);
                                serde_json::to_value(answer).map_err(|e| {
                                    EngineError::new(ErrorCode::Internal, format!("origin: {e}"))
                                })
                            }
                            // An ask the engine kept no record of grants nothing.
                            None => Err(self.origin_denied(*reply, host)),
                        }
                    } else {
                        Err(self.origin_denied(*reply, host))
                    };
                    self.deliver(host, *reply, answer);
                }
            }
            WebEvent::AgentConfirmDecided { reply, allowed } => {
                if self
                    .take_wait(*reply, |w| matches!(w, Wait::AgentConfirm { .. }))
                    .is_some()
                {
                    return Some(Answer::Confirm(*reply, *allowed));
                }
            }
            WebEvent::AgentConfirmProved { reply, proof } => {
                if self
                    .take_wait(*reply, |w| matches!(w, Wait::AgentProve { .. }))
                    .is_some()
                {
                    return Some(Answer::Proved(*reply, *proof));
                }
            }
            WebEvent::TimerFired { reply } => {
                // A timer is either what the reply waits for, or its timeout.
                if let Some(wait) = self.take_wait(*reply, |_| true) {
                    let answer = match wait {
                        Wait::Timer => Ok(Value::Null),
                        // A pick that nobody clicked: it ends with no word, and the picker is
                        // taken out of the page (`curtain.finish`).
                        Wait::Pick(tab) => {
                            return Some(Answer::Pick(PickReply {
                                reply: *reply,
                                tab,
                                result: PickResult::TimedOut,
                            }));
                        }
                        // The engine's own request (`float_on_leave`): nobody asked, so nobody is
                        // told that it timed out.
                        Wait::Pip {
                            automatic: true, ..
                        } => return None,
                        // The schedule's one-shot timer fired: the daily check runs (and arms the
                        // next one).
                        Wait::UpdateTick => return Some(Answer::UpdateTick),
                        // An update step whose answer never came: it ends as a timeout. A late
                        // answer finds no wait and is dropped.
                        Wait::UpdateFeed { silent } => {
                            return Some(Answer::Update(UpdateAnswer {
                                reply: *reply,
                                silent,
                                finished: Finished::Failed {
                                    step: UpdateStep::Check,
                                    why: UpdateFailure::Timeout,
                                },
                            }));
                        }
                        // Nobody answered the approval sheet in time: denied.
                        Wait::AgentSession { .. } => Err(agent_session_denied()),
                        Wait::AgentOrigin { .. } => Err(self.origin_denied(*reply, host)),
                        // Nobody answered the confirmation bar in time: declined.
                        // Nor the Touch ID sheet: declined too.
                        Wait::AgentConfirm { .. } | Wait::AgentProve { .. } => {
                            self.confirm_timed_out(*reply, host);
                            Err(self.confirm_declined(*reply))
                        }
                        // The new document did not finish loading in time: the page's own wait
                        // answers a timeout the same way.
                        Wait::AgentLoad { timeout_ms, .. } => agent_load_answer(false, timeout_ms),
                        Wait::UpdateStage { silent, .. } => {
                            return Some(Answer::Update(UpdateAnswer {
                                reply: *reply,
                                silent,
                                finished: Finished::Failed {
                                    step: UpdateStep::Download,
                                    why: UpdateFailure::Timeout,
                                },
                            }));
                        }
                        Wait::Loaded(_)
                        | Wait::Eval(_)
                        | Wait::DataCleared
                        | Wait::AgentSnapshot { .. }
                        | Wait::AgentAct { .. }
                        | Wait::AgentFillForm { .. }
                        | Wait::AgentWaitFor { .. }
                        | Wait::AgentFindRefs { .. }
                        | Wait::AgentNetworkBody { .. }
                        | Wait::AgentPageShim { .. }
                        | Wait::AgentStorage { .. }
                        | Wait::AgentPageInfo { .. }
                        | Wait::AgentFacts { .. }
                        | Wait::Find(_)
                        | Wait::Reader { .. }
                        | Wait::Pip { .. } => {
                            Err(EngineError::new(ErrorCode::Timeout, "timed out"))
                        }
                    };
                    self.deliver(host, *reply, answer);
                }
            }
            WebEvent::LoadFinished { tab } => {
                let done: Vec<ReplyId> = self
                    .waits
                    .iter()
                    .filter(|(_, w)| {
                        **w == Wait::Loaded(*tab)
                            || matches!(w, Wait::AgentLoad { tab: t, .. } if t == tab)
                    })
                    .map(|(reply, _)| *reply)
                    .collect();
                let now = self.clock.now();
                for reply in done {
                    let answer = match self.waits.remove(&reply) {
                        // `agent.waitFor {condition: load}` that waited for a navigation.
                        Some(Wait::AgentLoad { since, .. }) => {
                            agent_load_answer(true, now.0.saturating_sub(since.0))
                        }
                        _ => Ok(Value::Null),
                    };
                    self.deliver(host, reply, answer);
                }
            }
            WebEvent::ContentCrashed { tab } => {
                self.fail_waits_of(*tab, ErrorCode::WebEngine, "page crashed", host);
            }
            // The page went to another document: a search of the one that went has no answer.
            WebEvent::Committed { tab, .. } => {
                self.agent_snapshots.remove_tab(*tab);
                self.fail_find_waits_of(*tab, "the page navigated", host);
                self.fail_pick_waits_of(*tab, ErrorCode::NotFound, "the page navigated", host);
                self.fail_pip_waits_of(*tab, ErrorCode::NotFound, "the page navigated", host);
            }
            WebEvent::AgentConsole { tab, entry } => {
                if self.state.world_is_test {
                    self.agent_diag.push_console(*tab, entry.clone());
                }
                return None;
            }
            WebEvent::AgentNetwork { tab, entry } => {
                if self.state.world_is_test {
                    self.agent_diag.upsert_network(*tab, (**entry).clone());
                }
                return None;
            }
            // `LoadFinished` follows it: the waits end there.
            WebEvent::Title { .. }
            | WebEvent::LoadFailed { .. }
            | WebEvent::IconLinks { .. }
            | WebEvent::IconFetched { .. }
            | WebEvent::Opened { .. }
            | WebEvent::ExternalScheme { .. }
            | WebEvent::CloseRequested { .. }
            | WebEvent::DownloadStarted { .. }
            | WebEvent::DownloadProgress { .. }
            | WebEvent::DownloadHeld { .. }
            | WebEvent::DownloadFinished { .. }
            | WebEvent::DownloadFailed { .. }
            | WebEvent::PipChanged { .. }
            | WebEvent::Sound { .. }
            | WebEvent::Capturing { .. }
            | WebEvent::InUse { .. }
            | WebEvent::LiveWork { .. }
            | WebEvent::Dialog { .. }
            | WebEvent::SignInField { .. }
            | WebEvent::SignInFieldLeft { .. }
            | WebEvent::SignInSent { .. }
            | WebEvent::SignInName { .. }
            | WebEvent::SignInFormsGone { .. }
            | WebEvent::SignInRefused { .. }
            | WebEvent::SignInChecked { .. } => {}
        }
        None
    }

    /// Runs `reader.finish` on the page's text and gives its answer to the reply (`Wait::Reader`).
    /// The command opens the reader tab or says why not (`Unavailable`: no article, too large; a
    /// stale page is `NotFound`), and its events and effects are applied like any command's.
    fn finish_reader(&mut self, a: ReaderAnswer, web: &mut dyn WebEngine, host: &mut dyn Host) {
        let ReaderAnswer {
            reply,
            tab,
            navs,
            select,
            text,
        } = a;
        let params =
            serde_json::json!({ "tab": tab, "navs": navs, "select": select, "text": text });
        let answer = if self.registry.get(READER_FINISH_COMMAND).is_none() {
            Err(EngineError::new(
                ErrorCode::Internal,
                format!("no command `{READER_FINISH_COMMAND}`"),
            ))
        } else {
            match self.run_command(READER_FINISH_COMMAND, params, Call::internal(), web, host) {
                Ok(Outcome::Ready(v)) => Ok(v),
                Ok(Outcome::Pending(_)) => Err(EngineError::new(
                    ErrorCode::Internal,
                    "reader.finish does not wait",
                )),
                Err(e) => Err(e),
            }
        };
        self.deliver(host, reply, answer);
    }

    /// Runs `curtain.finish` on what the page (or the timer) said about a pick and gives its answer
    /// to the reply (`Wait::Pick`). The command makes the rule or says why not (a stale answer is
    /// `NotFound`); whatever it answered, the pick is over, so a refusal does not leave it in the
    /// state.
    fn finish_pick(&mut self, a: PickReply, web: &mut dyn WebEngine, host: &mut dyn Host) {
        let PickReply { reply, tab, result } = a;
        let answer = if self.registry.get(PICK_FINISH_COMMAND).is_none() {
            Err(EngineError::new(
                ErrorCode::Internal,
                format!("no command `{PICK_FINISH_COMMAND}`"),
            ))
        } else {
            let params = serde_json::json!({ "tab": tab, "token": reply, "result": result });
            match self.run_command(PICK_FINISH_COMMAND, params, Call::internal(), web, host) {
                Ok(Outcome::Ready(v)) => Ok(v),
                Ok(Outcome::Pending(_)) => Err(EngineError::new(
                    ErrorCode::Internal,
                    "curtain.finish does not wait",
                )),
                Err(e) => Err(e),
            }
        };
        if self
            .state
            .picks
            .get(&tab)
            .is_some_and(|pick| pick.token == reply)
        {
            self.apply_event(&Event::PickEnded { tab }, host);
        }
        self.deliver(host, reply, answer);
    }

    /// Runs `pip.finish` on what the page answered a picture-in-picture request and gives its
    /// answer to the reply (`Wait::Pip`). The command makes the tab float or not, or says the answer
    /// is stale (`NotFound`: another page, a tab that went). The engine's own request
    /// (`automatic`) runs it too, for the tab's sake, and tells nobody the answer.
    fn finish_pip(&mut self, a: PipReply, web: &mut dyn WebEngine, host: &mut dyn Host) {
        let PipReply {
            reply,
            tab,
            navs,
            automatic,
            answer,
        } = a;
        let result = if self.registry.get(PIP_FINISH_COMMAND).is_none() {
            Err(EngineError::new(
                ErrorCode::Internal,
                format!("no command `{PIP_FINISH_COMMAND}`"),
            ))
        } else {
            let params = serde_json::json!({ "tab": tab, "navs": navs, "answer": answer });
            match self.run_command(PIP_FINISH_COMMAND, params, Call::internal(), web, host) {
                Ok(Outcome::Ready(v)) => Ok(v),
                Ok(Outcome::Pending(_)) => Err(EngineError::new(
                    ErrorCode::Internal,
                    "pip.finish does not wait",
                )),
                Err(e) => Err(e),
            }
        };
        if !automatic {
            self.deliver(host, reply, result);
        }
    }

    /// Runs `update.finish` on how an update step ended and gives its answer to the reply
    /// (`Wait::UpdateFeed`, `Wait::UpdateStage`): the report, or, when the step failed, the fixed
    /// sentence of its reason as an error. A silent step (the schedule's, or `auto_update`'s) tells
    /// nobody: the state says it.
    fn finish_update(&mut self, a: UpdateAnswer, web: &mut dyn WebEngine, host: &mut dyn Host) {
        let UpdateAnswer {
            reply,
            silent,
            finished,
        } = a;
        let params = serde_json::json!({ "reply": reply, "silent": silent, "outcome": finished });
        let answer = if self.registry.get(UPDATE_FINISH_COMMAND).is_none() {
            Err(EngineError::new(
                ErrorCode::Internal,
                format!("no command `{UPDATE_FINISH_COMMAND}`"),
            ))
        } else {
            match self.run_command(UPDATE_FINISH_COMMAND, params, Call::internal(), web, host) {
                Ok(Outcome::Ready(v)) => report_answer(v),
                Ok(Outcome::Pending(_)) => Err(EngineError::new(
                    ErrorCode::Internal,
                    "update.finish does not wait",
                )),
                Err(e) => Err(e),
            }
        };
        if !silent {
            self.deliver(host, reply, answer);
        }
    }

    /// The schedule's timer fired: the daily check (`update.check`), which arms the next one. Its
    /// refusals (updates are off) are nobody's news.
    fn run_update_check(&mut self, web: &mut dyn WebEngine, host: &mut dyn Host) {
        let _quiet = self.run_command(
            UPDATE_CHECK_COMMAND,
            serde_json::json!({}),
            Call::internal(),
            web,
            host,
        );
    }

    /// An update effect the app refused (or panicked on): its answer will never come, so the step
    /// ends now as a failure (`Off`: the app has no updater to do it) rather than leave the state
    /// `Checking` or `Downloading` for ever.
    fn update_effect_refused(
        &mut self,
        effect: &Effect,
        web: &mut dyn WebEngine,
        host: &mut dyn Host,
    ) {
        let (reply, step) = match effect {
            Effect::UpdateFetchFeed { reply, .. } => (*reply, UpdateStep::Check),
            Effect::UpdateStage { reply, .. } => (*reply, UpdateStep::Download),
            _ => return,
        };
        let silent = match self.waits.remove(&reply) {
            Some(Wait::UpdateFeed { silent } | Wait::UpdateStage { silent, .. }) => silent,
            _ => return,
        };
        self.finish_update(
            UpdateAnswer {
                reply,
                silent,
                finished: Finished::Failed {
                    step,
                    why: UpdateFailure::Off,
                },
            },
            web,
            host,
        );
    }

    /// Removes and returns the wait of `reply` if there is one and `wanted` accepts it.
    fn take_wait(&mut self, reply: ReplyId, wanted: impl Fn(Wait) -> bool) -> Option<Wait> {
        let wait = *self.waits.get(&reply)?;
        wanted(wait).then(|| {
            self.waits.remove(&reply);
            wait
        })
    }
}

/// What `update.finish` answered, as the reply's answer: the report, or, when the step it ended
/// failed (`UpdateReport::failure`), an error with that reason's fixed sentence and code (nothing the
/// network said is in it).
/// The answer to an agent session the person denied, or did not answer in time (ADR-010).
/// The answer of `agent.waitFor {condition: load}` that the engine gives itself (`Wait::AgentLoad`):
/// the same shape as the page's own wait (`AgentWaitForOutput`).
fn agent_load_answer(met: bool, elapsed_ms: u64) -> Result<Value, EngineError> {
    let out = crate::cmds::AgentWaitForOutput {
        condition: crate::cmds::AgentWaitCondition::Load,
        met,
        timed_out: !met,
        elapsed_ms,
    };
    serde_json::to_value(out)
        .map_err(|e| EngineError::new(ErrorCode::Internal, format!("waitFor answer: {e}")))
}

/// Does the page of `tab` stand still until its own question is answered?
fn asks_a_question(tab: &emblem_domain::Tab) -> bool {
    tab.dialogs.iter().any(|d| d.kind.stops_the_page())
}

fn question_waits() -> EngineError {
    EngineError::new(ErrorCode::Unavailable, crate::cmds::AGENT_QUESTION_WAITS)
}

fn agent_session_denied() -> EngineError {
    EngineError::new(ErrorCode::Unavailable, crate::cmds::AGENT_SESSION_DENIED)
}

fn report_answer(value: Value) -> Result<Value, EngineError> {
    match serde_json::from_value::<UpdateReport>(value.clone()) {
        Ok(UpdateReport {
            failure: Some(why), ..
        }) => Err(EngineError::new(why.code(), why.sentence())),
        Ok(_) => Ok(value),
        Err(e) => Err(EngineError::new(
            ErrorCode::Internal,
            format!("update.finish answered something else: {e}"),
        )),
    }
}

/// The tab whose page `effect` starts loading, if it does (see the docs of `Effect`).
fn starts_load(effect: &Effect) -> Option<TabId> {
    match effect {
        Effect::Navigate { tab, .. }
        | Effect::Reload { tab }
        | Effect::ReloadFromOrigin { tab }
        | Effect::Back { tab }
        | Effect::Forward { tab }
        | Effect::RestoreView { tab }
        | Effect::CreateReaderView { tab, .. }
        | Effect::CreateView {
            tab, url: Some(_), ..
        } => Some(*tab),
        _ => None,
    }
}

/// Calls into a port so that a panic in it is an error (`Internal`), not a crash (R5).
fn guarded<R>(what: &str, f: impl FnOnce() -> R) -> Result<R, EngineError> {
    catch_unwind(AssertUnwindSafe(f)).map_err(|payload| {
        EngineError::new(
            ErrorCode::Internal,
            format!("{what} panicked: {}", panic_message(payload.as_ref())),
        )
    })
}

fn surface_name(s: Surface) -> &'static str {
    match s {
        Surface::Ui => "ui",
        Surface::Script => "script",
        Surface::Internal => "internal",
    }
}

/// The text of a panic: `panic!("..")` carries a `&str` or a `String`; anything else (a
/// `resume_unwind` of another type) has no text to show.
fn panic_message(payload: &(dyn Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_owned()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "(no message)".to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panic_message_is_a_str_or_a_string() {
        let boxed: Box<dyn Any + Send> = Box::new("plain");
        assert_eq!(panic_message(boxed.as_ref()), "plain");
        let boxed: Box<dyn Any + Send> = Box::new(String::from("formatted 7"));
        assert_eq!(panic_message(boxed.as_ref()), "formatted 7");
        let boxed: Box<dyn Any + Send> = Box::new(7_u8);
        assert_eq!(panic_message(boxed.as_ref()), "(no message)");
    }

    #[test]
    fn surfaces_have_a_name() {
        assert_eq!(surface_name(Surface::Ui), "ui");
        assert_eq!(surface_name(Surface::Script), "script");
        assert_eq!(surface_name(Surface::Internal), "internal");
    }
}
