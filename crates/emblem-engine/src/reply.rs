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
    /// `WebEvent::EvalResult` (or `ScreenshotDone`) carrying the reply's id.
    Eval,
    /// `WebEvent::TimerFired` carrying the reply's id, after the `Effect::Timer` delay.
    Timer,
}
