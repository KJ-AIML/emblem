//! `Ctx`: what a command's `run` sees. It reads the state and collects what the command wants
//! done: events, effects and pending replies, each in the order the command asked. Nothing is
//! applied here: the engine takes the collected output (`finish`) and applies it. Ported from
//! `talvyn-mesh`'s `mesh-engine/src/ctx.rs`, which held a database transaction; this holds a
//! read-only borrow of `BrowserState` instead.

use std::collections::BTreeSet;
use std::sync::Arc;

use emblem_domain::reader::{Budget, Unlimited};
use emblem_domain::{BrowserState, Event, Pressure};
use emblem_primitives::{DialogId, IdGen, Millis, PopupId, ReplyId, SpaceId, TabId};

use crate::command::Surface;
use crate::effects::Effect;
use crate::ports::{Capabilities, Stopwatch};
use crate::reply::Wait;

/// What a command's `run` sees. Built by `Engine::execute` for one call.
#[derive(Debug)]
pub struct Ctx<'a> {
    state: &'a BrowserState,
    now: Millis,
    surface: Surface,
    ids: IdGen,
    events: Vec<Event>,
    effects: Vec<Effect>,
    pendings: Vec<(ReplyId, Wait)>,
    stopwatch: Option<Arc<dyn Stopwatch>>,
    caps: Capabilities,
    agent_diag: Option<&'a crate::cmds::AgentDiagCache>,
    /// The approved agent session the call comes from, and the origins it holds (ADR-010).
    agent: Option<crate::agent_access::AgentGrant>,
    agent_origins: Option<&'a crate::agent_access::SessionOrigins>,
    /// The spaces the call's agent session may use (ADR-010 decision 4, MCP 3d-ii): `None` when
    /// the engine holds no scope for it, which is no space at all.
    agent_scope: Option<&'a BTreeSet<SpaceId>>,
    /// The tabs agent sessions work in, whoever makes this call.
    agent_tabs: Option<&'a crate::agent_access::AgentTabs>,
}

/// Everything a command collected, in order, for the engine to apply: events first (to the state,
/// then to the store), then effects (to the ports). On an error or a panic the engine drops it
/// all.
///
/// For each event the engine does `state.apply(&event)` and then
/// `Persisted::from_event(&event, &state)`, in that order: the record is built from the state
/// after the event (see `Persisted::from_event` in `emblem-store/src/persisted.rs`, line 57).
#[derive(Debug, Clone)]
pub struct CtxOutput {
    pub events: Vec<Event>,
    pub effects: Vec<Effect>,
    /// Each reply id the command allocated, with what it waits for.
    pub pendings: Vec<(ReplyId, Wait)>,
    /// The id generator after the command's allocations. The engine puts it back in
    /// `BrowserState::ids`, so the next call does not reuse an id.
    pub ids: IdGen,
}

impl<'a> Ctx<'a> {
    /// `ids` is a copy of `state.ids`: the state is borrowed read-only, so the command allocates
    /// from the copy and the engine takes the advanced one back from `finish`.
    pub fn new(state: &'a BrowserState, now: Millis, surface: Surface, ids: IdGen) -> Self {
        Self {
            state,
            now,
            surface,
            ids,
            events: Vec::new(),
            effects: Vec::new(),
            pendings: Vec::new(),
            stopwatch: None,
            caps: Capabilities::default(),
            agent_diag: None,
            agent: None,
            agent_origins: None,
            agent_scope: None,
            agent_tabs: None,
        }
    }

    /// The call comes from the approved agent session `grant`, which holds `origins` (ADR-010
    /// decision 4; `None` before the person granted it any) and may use the spaces of `scope`
    /// (MCP 3d-ii; `None` when the engine holds no scope for it: no space).
    pub(crate) fn with_agent(
        mut self,
        grant: Option<crate::agent_access::AgentGrant>,
        origins: Option<&'a crate::agent_access::SessionOrigins>,
        scope: Option<&'a BTreeSet<SpaceId>>,
    ) -> Self {
        self.agent = grant;
        self.agent_origins = origins;
        self.agent_scope = scope;
        self
    }

    /// The tabs agent sessions work in (`agent_keeps_awake`).
    pub(crate) fn with_agent_tabs(mut self, tabs: &'a crate::agent_access::AgentTabs) -> Self {
        self.agent_tabs = Some(tabs);
        self
    }

    /// Must `tab` stay awake under `pressure` for the agent session that works in it? Every place
    /// that puts a tab to sleep by itself asks.
    pub(crate) fn agent_keeps_awake(&self, tab: TabId, pressure: Pressure) -> bool {
        self.agent_tabs
            .is_some_and(|t| t.keeps_awake(tab, self.now, &self.state.settings, pressure))
    }

    /// May the call see and use the tabs of `space`? Always, but for an agent session (MCP
    /// 3d-ii): then only a space of its scope.
    pub fn may_use_space(&self, space: SpaceId) -> bool {
        match self.agent {
            None => true,
            Some(_) => self.agent_scope.is_some_and(|scope| scope.contains(&space)),
        }
    }

    /// The spaces the call's agent session may use, if the engine holds a scope for it.
    pub fn agent_scope(&self) -> Option<&'a BTreeSet<SpaceId>> {
        self.agent_scope
    }

    /// The approved agent session the call comes from (only the app's `Call::script_for_agent`
    /// carries one), or `None`.
    pub fn agent(&self) -> Option<crate::agent_access::AgentGrant> {
        self.agent
    }

    /// The origins the call's agent session holds, if it holds any.
    pub fn agent_origins(&self) -> Option<&'a crate::agent_access::SessionOrigins> {
        self.agent_origins
    }

    /// Diagnostic ring buffers (console + network) for `agent.consoleMessages`,
    /// `agent.networkRequests`, and `agent.networkRequest` (Phase 2b).
    pub(crate) fn with_agent_diag(mut self, diag: &'a crate::cmds::AgentDiagCache) -> Self {
        self.agent_diag = Some(diag);
        self
    }

    /// Read-only access to the engine's bounded console + network caches.
    pub fn agent_diag(&self) -> Option<&'a crate::cmds::AgentDiagCache> {
        self.agent_diag
    }

    /// The engine's capabilities for this call (`agent.capabilities` and future capability checks).
    pub(crate) fn with_caps(mut self, caps: Capabilities) -> Self {
        self.caps = caps;
        self
    }

    /// What the web engine on this machine can do.
    pub fn caps(&self) -> Capabilities {
        self.caps
    }

    /// The call can ask for a time budget (`budget`) from `stopwatch` (the engine's, if it has one).
    pub(crate) fn with_stopwatch(mut self, stopwatch: Option<Arc<dyn Stopwatch>>) -> Self {
        self.stopwatch = stopwatch;
        self
    }

    /// A budget of `limit_ms` milliseconds for work whose size the page decides (`Stopwatch`); one
    /// that is never spent when the engine has no stopwatch (the work's size caps still hold).
    pub fn budget(&self, limit_ms: u64) -> Box<dyn Budget> {
        match &self.stopwatch {
            Some(stopwatch) => stopwatch.start(limit_ms),
            None => Box::new(Unlimited),
        }
    }

    /// The state as it was when the call began. Events emitted by this command are not in it.
    pub fn state(&self) -> &'a BrowserState {
        self.state
    }

    /// The time of this call, read from the `Clock` once.
    pub fn now(&self) -> Millis {
        self.now
    }

    /// The surface the call came from.
    pub fn surface(&self) -> Surface {
        self.surface
    }

    /// A fresh id for a tab the command is about to open (`Event::TabOpened`).
    pub fn next_tab_id(&mut self) -> TabId {
        self.ids.next_tab()
    }

    /// A fresh id for a window the command is about to open (`Event::WindowOpened`).
    pub fn next_window_id(&mut self) -> emblem_primitives::WindowId {
        self.ids.next_window()
    }

    /// A fresh id for a pop-up the command is about to list (`Event::PopupBlocked`).
    pub fn next_popup_id(&mut self) -> PopupId {
        self.ids.next_popup()
    }

    /// A fresh id for a dialog of the engine's own (`DialogKind::External`), from
    /// `DialogId::ENGINE_FIRST` up, so it never meets one the web engine made.
    pub fn next_dialog_id(&mut self) -> DialogId {
        self.ids.next_dialog()
    }

    /// The id generator itself, for a domain function that takes one (`SessionDoc::restore`
    /// gives each restored tab a fresh id). The engine keeps what it advanced to, as for
    /// `next_tab_id`.
    pub(crate) fn ids_mut(&mut self) -> &mut IdGen {
        &mut self.ids
    }

    /// Queue an event. The engine applies it to the state and then persists it.
    pub fn emit(&mut self, e: Event) {
        self.events.push(e);
    }

    /// Queue an effect. The engine runs it through the ports after the events are applied.
    pub fn effect(&mut self, f: Effect) {
        self.effects.push(f);
    }

    /// Allocate a reply id and record what it waits for. The command returns
    /// `Outcome::Pending(id)` (and puts the id in the effect that will answer it, if any).
    pub fn pending(&mut self, wait: Wait) -> ReplyId {
        let id = self.ids.next_reply();
        self.pendings.push((id, wait));
        id
    }

    /// The number of a question to a page that nobody waits on (`Effect::AskLiveWork`): from the same
    /// counter as the replies, so no two questions share one.
    pub(crate) fn next_ask(&mut self) -> ReplyId {
        self.ids.next_reply()
    }

    /// Has the command emitted an event or an effect? (`Kind::Query` may not.)
    pub(crate) fn has_emitted(&self) -> bool {
        !self.events.is_empty() || !self.effects.is_empty()
    }

    /// The collected output, for the engine.
    pub fn finish(self) -> CtxOutput {
        CtxOutput {
            events: self.events,
            effects: self.effects,
            pendings: self.pendings,
            ids: self.ids,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn closed(n: u64) -> Event {
        Event::TabClosed(TabId(n))
    }

    #[test]
    fn ctx_collects_events_and_effects_in_order() {
        let state = BrowserState::default();
        let mut ctx = Ctx::new(&state, Millis(5), Surface::Script, IdGen::new());
        ctx.emit(closed(1));
        ctx.effect(Effect::Reload { tab: TabId(1) });
        ctx.emit(closed(2));
        ctx.effect(Effect::FocusField);
        ctx.emit(Event::TabSelected {
            id: TabId(3),
            at: Millis(5),
        });
        ctx.effect(Effect::DestroyView {
            tab: TabId(2),
            snapshot: true,
        });
        let out = ctx.finish();
        assert_eq!(
            out.events,
            [
                closed(1),
                closed(2),
                Event::TabSelected {
                    id: TabId(3),
                    at: Millis(5)
                }
            ]
        );
        assert_eq!(
            out.effects,
            [
                Effect::Reload { tab: TabId(1) },
                Effect::FocusField,
                Effect::DestroyView {
                    tab: TabId(2),
                    snapshot: true
                },
            ]
        );
        assert!(out.pendings.is_empty());
    }

    #[test]
    fn a_fresh_ctx_has_collected_nothing() {
        let state = BrowserState::default();
        let ctx = Ctx::new(&state, Millis(0), Surface::Ui, IdGen::new());
        assert!(!ctx.has_emitted());
        let out = ctx.finish();
        assert!(out.events.is_empty() && out.effects.is_empty() && out.pendings.is_empty());
    }

    #[test]
    fn has_emitted_sees_an_event_or_an_effect_but_not_a_pending() {
        let state = BrowserState::default();
        let mut ctx = Ctx::new(&state, Millis(0), Surface::Ui, IdGen::new());
        ctx.pending(Wait::Timer);
        assert!(!ctx.has_emitted());
        ctx.emit(closed(1));
        assert!(ctx.has_emitted());
        let mut ctx = Ctx::new(&state, Millis(0), Surface::Ui, IdGen::new());
        ctx.effect(Effect::FocusField);
        assert!(ctx.has_emitted());
    }

    #[test]
    fn pending_allocates_increasing_reply_ids_and_records_the_waits() {
        let state = BrowserState::default();
        let mut ctx = Ctx::new(&state, Millis(0), Surface::Script, IdGen::new());
        let a = ctx.pending(Wait::Loaded(TabId(4)));
        let b = ctx.pending(Wait::Eval(TabId(5)));
        let c = ctx.pending(Wait::Timer);
        assert_eq!((a, b, c), (ReplyId(1), ReplyId(2), ReplyId(3)));
        // The pending pairs and the effects that carry the ids keep the order they were asked in.
        ctx.effect(Effect::Timer {
            after_ms: 10,
            reply: c,
        });
        let out = ctx.finish();
        assert_eq!(
            out.pendings,
            [
                (ReplyId(1), Wait::Loaded(TabId(4))),
                (ReplyId(2), Wait::Eval(TabId(5))),
                (ReplyId(3), Wait::Timer),
            ]
        );
    }

    #[test]
    fn reply_ids_continue_from_the_seed_and_come_back_advanced() {
        let state = BrowserState::default();
        let mut seed = IdGen::new();
        seed.next_reply();
        seed.next_reply();
        seed.next_tab();
        let mut ctx = Ctx::new(&state, Millis(0), Surface::Internal, seed);
        assert_eq!(ctx.pending(Wait::Eval(TabId(1))), ReplyId(3));
        assert_eq!(ctx.next_tab_id(), TabId(2));
        let mut out = ctx.finish();
        // The engine writes `out.ids` back into the state: the next ids are new ones.
        assert_eq!(out.ids.next_reply(), ReplyId(4));
        assert_eq!(out.ids.next_tab(), TabId(3));
    }

    #[test]
    fn state_now_and_surface_are_what_the_engine_gave() {
        let state = BrowserState {
            world_is_test: true,
            ..BrowserState::default()
        };
        let mut ctx = Ctx::new(&state, Millis(42), Surface::Internal, IdGen::new());
        assert_eq!(ctx.now(), Millis(42));
        assert_eq!(ctx.surface(), Surface::Internal);
        // The state can be held while the command emits: `state()` does not borrow the ctx.
        let st = ctx.state();
        ctx.emit(closed(9));
        assert!(st.world_is_test);
        assert_eq!(ctx.finish().events, [closed(9)]);
    }
}
