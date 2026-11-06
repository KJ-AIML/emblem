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
//! 6. `run`, under `catch_unwind` (R5): a panic is `Internal`;
//! 7. the events, in order: `state.apply`, then the record `Persisted::from_event` builds from the
//!    state after that event goes to `Host::persist` (R4: no record for a private tab);
//! 8. the pending replies the command registered are kept;
//! 9. the effects, in order, through `WebEngine::apply`. The surface a `CreateView` or
//!    `RestoreView` answers with goes into the tab as one more event, `Event::TabLife`.
//!
//! What `run` collected (events, effects, pendings, the advanced id generator) is applied only
//! after it returned `Ok`: on an error or a panic all of it is dropped, so a failed command
//! consumes no ids either.
//!
//! An effect that the web engine refuses does not undo the events: the state changed, and the
//! call still succeeds. The refusals are kept for the app to read (`last_effect_errors`), and the
//! rest of the effects still run.

use std::any::Any;
use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use emblem_domain::{BrowserState, Event, Life};
use emblem_primitives::{Clock, ErrorCode, ReplyId};
use emblem_store::Persisted;
use serde_json::Value;

use crate::command::{Access, Call, Surface};
use crate::ctx::{Ctx, CtxOutput};
use crate::effects::Effect;
use crate::error::EngineError;
use crate::ports::{Host, WebEngine, WebEvent};
use crate::registry::Registry;
use crate::reply::{Outcome, Wait};

/// The command that `on_web_event` hands every web event to, once the registry has it.
const WEB_EVENT_COMMAND: &str = "tab.webEvent";

/// The registry, the state and the replies still owed. See the module docs for what `execute`
/// does.
pub struct Engine {
    registry: Registry,
    state: BrowserState,
    clock: Arc<dyn Clock>,
    /// The replies that have not been answered, with what each waits for. A reply leaves this
    /// map when it is resolved, so an answer that comes twice resolves once.
    waits: BTreeMap<ReplyId, Wait>,
    /// What the web engine refused during the latest `execute`.
    effect_errors: Vec<EngineError>,
}

impl Engine {
    /// An engine over `registry` that starts from `state`. `clock` is read once per call, for
    /// `Ctx::now`.
    pub fn new(registry: Registry, state: BrowserState, clock: Arc<dyn Clock>) -> Engine {
        Engine {
            registry,
            state,
            clock,
            waits: BTreeMap::new(),
            effect_errors: Vec::new(),
        }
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

        let spec = self
            .registry
            .get(id)
            .ok_or_else(|| EngineError::new(ErrorCode::NotFound, format!("no command `{id}`")))?;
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
        spec.is_available(&self.state)?;
        spec.check_params(&params)?;

        // `run` sees the state through a shared borrow only, so a panic cannot leave it half
        // changed; the ctx and everything it collected are dropped with the unwind.
        let now = self.clock.now();
        let ran = catch_unwind(AssertUnwindSafe(|| {
            let mut ctx = Ctx::new(&self.state, now, call.surface(), self.state.ids.clone());
            let result = (spec.run)(&mut ctx, params);
            (result, ctx.finish())
        }));
        let (outcome, out) = match ran {
            Ok((Ok(outcome), out)) => (outcome, out),
            Ok((Err(e), _dropped)) => return Err(e),
            Err(payload) => {
                return Err(EngineError::new(
                    ErrorCode::Internal,
                    format!(
                        "command `{id}` panicked: {}",
                        panic_message(payload.as_ref())
                    ),
                ));
            }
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

        self.commit(out, web, host);
        Ok(outcome)
    }

    /// Something happened outside the engine (the web engine sent it, or the app, for a timer).
    ///
    /// First the pending replies it answers are resolved through `Host::reply` and forgotten:
    /// `EvalResult` and `ScreenshotDone` answer the `Wait::Eval` reply they name, `LoadFinished`
    /// every `Wait::Loaded` for that tab, and `TimerFired` the reply it names (`Err` with
    /// `ErrorCode::Timeout` if it waited for something else, `Ok` if it was a `Wait::Timer`).
    /// An answer for a reply that is no longer pending (it came twice, or the other half of a
    /// load-or-timeout pair came second) is ignored.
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
        self.resolve_waits(&e, host);
        if self.registry.get(WEB_EVENT_COMMAND).is_none() {
            return Ok(());
        }
        let event = serde_json::to_value(&e).map_err(|err| {
            EngineError::new(ErrorCode::Internal, format!("web event is not JSON: {err}"))
        })?;
        let params = serde_json::json!({ "event": event });
        self.execute(WEB_EVENT_COMMAND, params, Call::internal(), web, host)
            .map(drop)
    }

    /// The state as it is now. Read-only: only `execute` changes it.
    pub fn snapshot(&self) -> &BrowserState {
        &self.state
    }

    /// The ids of the commands exposed on `surface`, in registration order. It is the list of
    /// what may be called there, whatever the state: `available` is only looked at by
    /// `execute`, which says why a command is off.
    pub fn list(&self, surface: Surface) -> Vec<&'static str> {
        self.registry
            .iter()
            .filter(|s| s.surfaces().contains(surface))
            .map(|s| s.id())
            .collect()
    }

    /// What the web engine refused during the latest `execute` (and so the latest
    /// `on_web_event` that ran `tab.webEvent`), as `ErrorCode::WebEngine` errors in the order
    /// the effects ran. It is cleared at the start of every `execute`, so it holds the errors of
    /// one call; a call that failed before its effects ran leaves it empty.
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
        for effect in &effects {
            self.run_effect(effect, web, host);
        }
    }

    /// The state changes first, then the store hears of it: the record is built from the state
    /// after the event (`Persisted::from_event`).
    fn apply_event(&mut self, e: &Event, host: &mut dyn Host) {
        self.state.apply(e);
        if let Some(record) = Persisted::from_event(e, &self.state) {
            host.persist(record);
        }
    }

    fn run_effect(&mut self, effect: &Effect, web: &mut dyn WebEngine, host: &mut dyn Host) {
        match web.apply(effect) {
            Ok(Some(surface)) => {
                // The web engine made a view; the tab learns its surface the way the state learns
                // everything, as an event. A tab that is not selected becomes Background when
                // the event is applied (selection normalises `Active`).
                if let Effect::CreateView { tab, .. } | Effect::RestoreView { tab } = effect {
                    let event = Event::TabLife {
                        id: *tab,
                        life: Life::Active,
                        surface: Some(surface),
                    };
                    self.apply_event(&event, host);
                }
            }
            Ok(None) => {}
            Err(refused) => {
                let error = EngineError::from(refused);
                self.effect_errors.push(error.clone());
                // An answer that only this effect could bring will never come: fail it now,
                // rather than leave the caller of a `Pending` waiting.
                if let Some(reply) = self.unanswerable_reply(effect) {
                    self.waits.remove(&reply);
                    host.reply(reply, Err(error));
                }
            }
        }
    }

    /// The pending reply that a refused `effect` leaves without an answer, if there is one: an
    /// `Eval` or `Screenshot` is answered by its page only, and a `Timer` by itself only when
    /// the reply is a `Wait::Timer` (as the timeout of a load it is not the only way out).
    fn unanswerable_reply(&self, effect: &Effect) -> Option<ReplyId> {
        let reply = match effect {
            Effect::Eval { reply, .. } | Effect::Screenshot { reply, .. } => *reply,
            Effect::Timer { reply, .. } if self.waits.get(reply) == Some(&Wait::Timer) => *reply,
            _ => return None,
        };
        self.waits.contains_key(&reply).then_some(reply)
    }

    /// Resolves the pending replies that `e` answers (see `on_web_event`).
    fn resolve_waits(&mut self, e: &WebEvent, host: &mut dyn Host) {
        match e {
            WebEvent::EvalResult { reply, value } => {
                if self.take_wait(*reply, |w| w == Wait::Eval).is_some() {
                    let answer = match value {
                        Ok(text) => Ok(Value::String(text.clone())),
                        Err(page_error) => {
                            Err(EngineError::new(ErrorCode::WebEngine, page_error.clone()))
                        }
                    };
                    host.reply(*reply, answer);
                }
            }
            WebEvent::ScreenshotDone { reply, ok } => {
                if self.take_wait(*reply, |w| w == Wait::Eval).is_some() {
                    let answer = if *ok {
                        Ok(Value::Null)
                    } else {
                        Err(EngineError::new(ErrorCode::WebEngine, "screenshot failed"))
                    };
                    host.reply(*reply, answer);
                }
            }
            WebEvent::TimerFired { reply } => {
                // A timer is either what the reply waits for, or its timeout.
                if let Some(wait) = self.take_wait(*reply, |_| true) {
                    let answer = match wait {
                        Wait::Timer => Ok(Value::Null),
                        Wait::Loaded(_) | Wait::Eval => {
                            Err(EngineError::new(ErrorCode::Timeout, "timed out"))
                        }
                    };
                    host.reply(*reply, answer);
                }
            }
            WebEvent::LoadFinished { tab } => {
                let done: Vec<ReplyId> = self
                    .waits
                    .iter()
                    .filter(|(_, w)| **w == Wait::Loaded(*tab))
                    .map(|(reply, _)| *reply)
                    .collect();
                for reply in done {
                    self.waits.remove(&reply);
                    host.reply(reply, Ok(Value::Null));
                }
            }
            WebEvent::Committed { .. }
            | WebEvent::Title { .. }
            | WebEvent::ContentCrashed { .. } => {}
        }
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
