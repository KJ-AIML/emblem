//! `FakeHost`: a `Host` that keeps what the engine handed it.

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
}

impl FakeHost {
    pub fn new() -> FakeHost {
        FakeHost::default()
    }
}

impl Host for FakeHost {
    fn persist(&mut self, p: Persisted<Record>) {
        self.persisted.push(p.into_inner());
    }

    fn reply(&mut self, id: ReplyId, v: Result<Value, EngineError>) {
        self.replies.push((id, v));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use emblem_domain::{BrowserState, Event, Tab};
    use emblem_primitives::{ErrorCode, Millis, TabId};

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
