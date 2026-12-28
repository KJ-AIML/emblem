//! `Outcome` and `Wait`: how a command that cannot answer at once says so.
//!
//! A command is synchronous and does no I/O, so an answer that depends on the web engine (the
//! text of a page, a screenshot, a load that has not finished) cannot be returned from `run`.
//! The command returns `Outcome::Pending(reply)` instead, and registers what it waits for with
//! `Ctx::pending`. The engine keeps the pair; when the matching `WebEvent` arrives it resolves
//! the reply through `Host::reply`.
//!
//! Pending replies are resolved by the engine, not by commands: `Engine::on_web_event` matches
//! `EvalResult`, `ScreenshotDone`, `FindResult` and `TimerFired` by reply id, and matches `LoadFinished(tab)`
//! against the pendings that hold `Wait::Loaded(tab)` (or `Wait::AgentLoad` of that tab).
//!
//! A reply that waits on a tab (`Loaded(tab)`, `Eval(tab)`) cannot outlive it or its page: when
//! the tab is closed (`Event::TabClosed`) the engine fails the reply with `NotFound`, when its page
//! crashes (`WebEvent::ContentCrashed`) with `WebEngine`, and when the tab becomes an internal
//! page (`Event::TabLife` to `Life::Internal`) with `Unavailable`, so no wait is left pending for
//! ever. An effect for such a reply that the engine refuses for an internal page (its error
//! starts with `INTERNAL_PAGE_REFUSED`) fails the reply at once, like any refused effect.

use emblem_primitives::{ReplyId, TabId};

/// What `Command::run` returns on success.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome<T> {
    /// The answer is here.
    Ready(T),
    /// The answer comes later, through `Host::reply` with this id. The command registered the id
    /// with `Ctx::pending`.
    Pending(ReplyId),
}

/// What a pending reply waits for. The engine, not a command, resolves it when the matching
/// `WebEvent` arrives (see the module docs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wait {
    /// `WebEvent::LoadFinished` of this tab.
    Loaded(TabId),
    /// `WebEvent::EvalResult` (or `ScreenshotDone`) carrying the reply's id; the tab is the one
    /// whose page runs the script or is photographed. Closing that tab, a crash of its page, or
    /// the tab becoming an internal page fails the reply (the page will never answer); so does
    /// the engine refusing the `Eval` or `Screenshot` (`INTERNAL_PAGE_REFUSED`).
    Eval(TabId),
    /// `WebEvent::FindResult` carrying the reply's id (a search of the tab's page, `page.find`).
    /// As `Eval`, closing the tab, a crash of its page or the tab becoming an internal page
    /// fails it; so does the page navigating (`WebEvent::Committed`): the answer would be about
    /// the page that went.
    Find(TabId),
    /// Reading mode (`reader.toggle`): the `Eval` of the page's HTML in `tab`, asked when the tab
    /// had been given `navs` pages (`Tab::navs`). It is resolved as an `Eval` is (a closed tab, a
    /// crash, a refused effect and the timer fail it), except that the answer is not the reply's:
    /// the engine runs the internal command `reader.finish` on the page's text, and the reply's
    /// answer is that command's (`select`: the reader tab takes the selection, as it does when
    /// the window asked). So the page's HTML never reaches the host.
    Reader { tab: TabId, navs: u32, select: bool },
    /// An element pick in `tab`'s page (`curtain.pick`, the Curtain): the reply is the pick's token.
    /// It is answered by what the page reports (`WebEvent::Picked`, `WebEvent::PickEnded`, run
    /// through the internal command `curtain.finish`, whose answer is the reply's), by the timeout
    /// (`WebEvent::TimerFired` on the same reply), or when the pick ends otherwise (a second
    /// ⇧⌘H: `cancelled`; the page navigating, the tab closing or its view going: `NotFound`, a
    /// stale pick the window says nothing of; its page crashing: `WebEngine`; a picker that could
    /// not start: the web engine's error).
    Pick(TabId),
    /// A picture-in-picture request on `tab`'s page (`pip.toggle`, or the engine's own
    /// `float_on_leave` leave, `automatic`), asked when the tab had been given `navs` pages
    /// (`Tab::navs`). It is answered by `WebEvent::PipResult` carrying the reply's id (the
    /// internal command `pip.finish` checks the page is still the one asked and its answer is the
    /// reply's) or by the timeout. A closed tab, a navigation, a crash and the web engine refusing
    /// the effect end it. An `automatic` request is the engine's own: the person did not ask, so
    /// whatever ends it, no answer is given to anyone (`Host::reply` is not called).
    Pip {
        tab: TabId,
        navs: u32,
        automatic: bool,
    },
    /// The updater's schedule: the one-shot timer `update.start` and `update.check` arm. When it
    /// fires (`WebEvent::TimerFired`) the engine runs the internal command `update.check`, which
    /// arms the next one. Nothing else waits on it: it has no host reply.
    UpdateTick,
    /// A check of the update feed (`Effect::UpdateFetchFeed`). It is answered by
    /// `WebEvent::UpdateFeed` or `UpdateFailed` carrying the reply's id (the internal command
    /// `update.finish` reads the answer and its answer is the reply's) or by the timeout. `silent`:
    /// the schedule asked, not a person, so whatever ends it, `Host::reply` is not called.
    UpdateFeed { silent: bool },
    /// The download and staging of build `build` (`Effect::UpdateStage`), answered by
    /// `WebEvent::UpdateStaged` or `UpdateFailed` carrying the reply's id, or by the timeout.
    /// `silent`: `auto_update` did it, so nobody is told but the state.
    UpdateStage { build: u32, silent: bool },
    /// `data.clear` (#8): `WebEvent::DataCleared` carrying the reply's id, or the timer. It belongs
    /// to no tab, and it goes on when the person changes profile.
    DataCleared,
    /// `WebEvent::TimerFired` carrying the reply's id, after the `Effect::Timer` delay.
    Timer,
    /// `agent.requestSession` on the real profile (ADR-010 decision 3): the person's answer,
    /// `WebEvent::AgentSessionDecided` carrying the reply's id, or the timer, which denies it.
    /// `mode` is the mode the agent asked for: an approval never grants more.
    AgentSession {
        mode: crate::agent_access::AgentMode,
    },
    /// `agent.requestOrigin` (ADR-010 decision 4): the person's answer to the grant prompt,
    /// `WebEvent::AgentOriginDecided` carrying the reply's id, or the timer, which denies it. The
    /// origin and level asked are the engine's, kept beside the wait (`Engine::origin_asks`).
    /// `session` is the agent session that asked: its end denies the ask.
    AgentOrigin { session: u64 },
    /// A held agent call's element facts (ADR-010 decision 5, MCP 3e-i): `Effect::AgentElementFacts`
    /// on `tab`, resolved by `WebEvent::EvalResult`, which the engine reads itself (the classifier,
    /// or the check after **Allow**); never the caller's answer as it is. Failed as an `Eval` is (a
    /// closed tab, a crash, a refused effect, the timer); the caller then gets that error.
    AgentFacts { tab: TabId },
    /// A held consequential call waiting for the person (ADR-010 decision 5): the confirmation
    /// bar's `WebEvent::AgentConfirmDecided` carrying the reply's id, or the timer, which declines
    /// it. `session` is the agent session that called: its end answers it. What was asked is the
    /// engine's, kept beside the wait (`Engine::held`).
    AgentConfirm { session: u64 },
    /// A held call on a high-risk site the person allowed (MCP 3e-ii): the app's authenticator
    /// answers `WebEvent::AgentConfirmProved` carrying the reply's id, or the timer declines it.
    /// `session` is the agent session that called: its end answers it.
    AgentProve { session: u64 },
    /// `agent.snapshot` (ADR-009): `Effect::AgentSnapshot` running the isolated-world ARIA
    /// snapshot script on `tab` (main frame + tracked child frames, or a single `frame`).
    /// Resolved by `WebEvent::EvalResult` (parsed, stitched, cached, and optionally diffed
    /// against `since`) or failed on timeout, tab close, crash, view destruction, or becoming an
    /// internal page.
    AgentSnapshot {
        tab: TabId,
        max_chars: usize,
        since: Option<u32>,
    },
    /// `agent.act` (ADR-009 Slice 1c): `Effect::AgentAct` running an isolated-world action +
    /// post-action snapshot on `tab`. Resolved by `WebEvent::EvalResult` (parsed into
    /// `AgentActOutput` with one-line summary + diff against latest cached snapshot).
    AgentAct { tab: TabId, max_chars: usize },
    /// `agent.fillForm` (ADR-009 Slice 1e): `Effect::AgentFillForm` running multi-field fills +
    /// post-action snapshot on `tab`. Resolved by `WebEvent::EvalResult`.
    AgentFillForm { tab: TabId, max_chars: usize },
    /// `agent.waitFor` (ADR-009 Slice 1e): `Effect::AgentWaitFor` waiting for a page condition on
    /// `tab`. Resolved by `WebEvent::EvalResult`.
    AgentWaitFor {
        tab: TabId,
        condition: crate::cmds::AgentWaitCondition,
    },
    /// `agent.waitFor {condition: load}` on a tab that is loading (`Tab::loading`, the state
    /// `tab.wait` reads): a navigation is under way, so the document there now is not the one to
    /// wait for. Resolved like `Loaded(tab)`, by `WebEvent::LoadFinished` of the tab, as
    /// `{met: true}`; its timer answers `{met: false, timed_out: true}` (the same shape as the
    /// page's own wait). `since` is when the call began, for `elapsed_ms`. A closed tab, a crash
    /// or the view going fail it, as they fail `Loaded`.
    AgentLoad {
        tab: TabId,
        since: emblem_primitives::Millis,
        timeout_ms: u64,
    },
    /// `agent.findRefs` (ADR-009 Slice 1e): `Effect::AgentFindRefs` searching refs across frames
    /// on `tab`. Resolved by `WebEvent::EvalResult`.
    AgentFindRefs { tab: TabId, max_results: usize },
    /// `agent.networkRequest` (Phase 2b): `Effect::AgentNetworkBody` fetching request/response
    /// bodies for entry `seq` on `tab`. Resolved by `WebEvent::EvalResult`.
    AgentNetworkBody {
        tab: TabId,
        seq: u64,
        max_bytes: usize,
    },
    /// `agent.enableShim` (Phase 2d): `Effect::AgentPageShim` installing, draining, or disabling
    /// the opt-in page-world console/fetch/XHR shim on `tab`. Resolved by `WebEvent::EvalResult`.
    AgentPageShim { tab: TabId },
    /// `agent.storage` (Phase 2e): `Effect::AgentStorage` inspecting cookies/storage/IndexedDB
    /// metadata on `tab`. Resolved by `WebEvent::EvalResult`.
    AgentStorage {
        tab: TabId,
        kind: crate::cmds::AgentStorageKind,
    },
    /// `agent.pageInfo` (Phase 2f): `Effect::Eval` running `agent_page_info.js` in the isolated
    /// world on `tab`. Resolved by `WebEvent::EvalResult`.
    AgentPageInfo { tab: TabId },
}
