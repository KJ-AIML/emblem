//! `Outcome` and `Wait`: how a command that cannot answer at once says so.
//!
//! A command is synchronous and does no I/O, so an answer that depends on the web engine (the
//! text of a page, a screenshot, a load that has not finished) cannot be returned from `run`.
//! The command returns `Outcome::Pending(reply)` instead, and registers what it waits for with
//! `Ctx::pending`. The engine keeps the pair; when the matching `WebEvent` arrives it resolves
//! the reply through `Host::reply`.
//!
//! Pending replies are resolved by the engine, not by commands: `Engine::on_web_event` matches
//! `EvalResult`, `ScreenshotDone` and `TimerFired` by reply id, and matches `LoadFinished(tab)`
//! against the pendings that hold `Wait::Loaded(tab)`.
//!
//! A reply that waits on a tab (`Loaded(tab)`, `Eval(tab)`) cannot outlive it: when the tab is
//! closed (`Event::TabClosed`) the engine fails the reply with `NotFound`, and when its page
//! crashes (`WebEvent::ContentCrashed`) with `WebEngine`, so no wait is left pending for ever.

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
    /// whose page runs the script or is photographed. Closing that tab or a crash of its page
    /// fails the reply (the page will never answer).
    Eval(TabId),
    /// `WebEvent::TimerFired` carrying the reply's id, after the `Effect::Timer` delay.
    Timer,
}
