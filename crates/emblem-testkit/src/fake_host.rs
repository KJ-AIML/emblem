//! `FakeHost`: a `Host` that keeps what the engine handed it.

use emblem_domain::agent_activity::ActivityRecord;
use emblem_engine::{EngineError, Host};
use emblem_primitives::ReplyId;
use emblem_store::{Persisted, Record};
use serde_json::Value;

/// An app side for tests: `persist` and `reply` push onto public vectors, in call order.
#[derive(Debug, Default)]
pub struct FakeHost {
    /// The records the engine asked the profile writer to keep (the `Persisted` wrapper taken
    /// off, so a test compares plain `Record`s).
    pub persisted: Vec<Record>,
    /// The `Pending` replies the engine resolved, with the answer.
    pub replies: Vec<(ReplyId, Result<Value, EngineError>)>,
    /// The agent activity log's records the engine handed over (ADR-010 decision 8), in order.
    pub activity: Vec<ActivityRecord>,
    /// While true, `persist` panics (nothing is kept), to show that the engine survives a host
    /// that crashes.
    pub panic_persist: bool,
    /// While true, `reply` panics (nothing is kept).
    pub panic_reply: bool,
}

impl FakeHost {
    pub fn new() -> FakeHost {
        FakeHost::default()
    }
}

impl Host for FakeHost {
    fn persist(&mut self, p: Persisted<Record>) {
        if self.panic_persist {
            // `resume_unwind`: unwinds like `panic!`, runs no panic hook, and no lint objects.
            std::panic::resume_unwind(Box::new("FakeHost::panic_persist"));
        }
        self.persisted.push(p.into_inner());
    }

    fn reply(&mut self, id: ReplyId, v: Result<Value, EngineError>) {
        if self.panic_reply {
            std::panic::resume_unwind(Box::new("FakeHost::panic_reply"));
        }
        self.replies.push((id, v));
    }

    fn activity(&mut self, record: ActivityRecord) {
        self.activity.push(record);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use emblem_domain::{BrowserState, Event, Tab};
    use emblem_primitives::{ErrorCode, Millis, TabId};

    #[test]
    fn the_panic_modes_keep_nothing_and_can_be_switched_off() {
        use std::panic::{AssertUnwindSafe, catch_unwind};
        let mut host = FakeHost::new();
        let mut state = BrowserState::default();
        let event = Event::TabOpened(Tab::new(TabId(1), Millis(0)));
        state.apply(&event);
        host.panic_persist = true;
        host.panic_reply = true;
        let record = Persisted::from_event(&event, &state).unwrap();
        assert!(catch_unwind(AssertUnwindSafe(|| host.persist(record))).is_err());
        assert!(
            catch_unwind(AssertUnwindSafe(|| host.reply(ReplyId(1), Ok(Value::Null)))).is_err()
        );
        assert!(host.persisted.is_empty() && host.replies.is_empty());
        host.panic_persist = false;
        host.panic_reply = false;
        host.reply(ReplyId(1), Ok(Value::Null));
        assert_eq!(host.replies.len(), 1);
    }

    #[test]
    fn it_keeps_records_and_replies_in_order() {
        let mut host = FakeHost::new();
        let mut state = BrowserState::default();
        let event = Event::TabOpened(Tab::new(TabId(1), Millis(0)));
        state.apply(&event);
        let p = Persisted::from_event(&event, &state).unwrap();
        host.persist(p);
        host.reply(ReplyId(1), Ok(Value::Null));
        host.reply(
            ReplyId(2),
            Err(EngineError::new(ErrorCode::Timeout, "late")),
        );
        assert!(matches!(host.persisted.as_slice(), [Record::Session(_)]));
        assert_eq!(
            host.replies,
            [
                (ReplyId(1), Ok(Value::Null)),
                (
                    ReplyId(2),
                    Err(EngineError::new(ErrorCode::Timeout, "late"))
                ),
            ]
        );
    }
}
