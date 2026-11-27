//! Where the engine's answers wait: `Host::reply` gives each `Pending` command's answer to
//! `Replies::land`, and whoever asked takes it from here.
//!
//! There are two kinds of asker.
//! - **The window** (find, reading mode, picture in picture, updates, hide anything) keeps the
//!   `ReplyId` of its own command and takes the answer out by id (`take`) after each call. What
//!   lands for an id nobody has claimed waits in a ring of at most `MAX_REPLIES`, the oldest gone
//!   first: answers nobody takes (a `float_on_leave` request has no asker) cannot pile up.
//! - **The script socket's router** (`script::Router`) claims the id of each request it parks
//!   (`claim_outcome`, right after `execute` returned `Pending(id)`), and from then on the answer
//!   goes straight to the router's inbox (`sink`) when it lands, never into the ring. So no number
//!   of other answers landing in between can push it out. At most `script::MAX_PARKED` ids are
//!   claimed at a time (the router refuses more before it runs the command), and `MAX_CLAIMS` (the
//!   same number) is held here whatever happens.
//!
//! An answer can land before `execute` has returned its id (a page that answers at once, a timer
//! of 0 ms): it is in the ring when the claim is made, and the claim takes it out and gives it
//! back at once. The ring holds the newest `MAX_REPLIES` answers, so that one is found unless
//! more than `MAX_REPLIES` other unclaimed answers landed during that one synchronous call, which
//! needs as many window requests waiting at once as that (the window holds a handful).

use std::collections::VecDeque;

use emblem_engine::EngineError;
#[cfg(any(unix, test))]
use emblem_engine::Outcome;
use emblem_primitives::ReplyId;
use futures::channel::mpsc::UnboundedSender;
use serde_json::Value;

/// The most unclaimed answers kept; the oldest goes first.
pub const MAX_REPLIES: usize = 256;

/// The most ids the router may have claimed at once: the router's own cap on waiting requests
/// (`script::MAX_PARKED`), so it never bites while every `Pending` is answered. If one never is (a bug
/// in the engine), the oldest claim is let go beyond this, so claims cannot pile up.
#[cfg(any(unix, test))]
pub const MAX_CLAIMS: usize = 256;

/// An answer on its way: what a `Pending` command ends with.
pub type Answer = Result<Value, EngineError>;

/// Where the router's answers go: its inbox.
pub type Sink = UnboundedSender<(ReplyId, Answer)>;

#[derive(Default)]
pub struct Replies {
    /// The answers nobody has claimed, oldest first, at most `MAX_REPLIES`.
    ring: VecDeque<(ReplyId, Answer)>,
    /// The ids the router waits for, oldest first, at most `MAX_CLAIMS`: their answers go to `sink`.
    claims: VecDeque<ReplyId>,
    sink: Option<Sink>,
}

impl Replies {
    /// From now on the answers of claimed ids go to `sink`.
    #[cfg(any(unix, test))]
    pub fn set_sink(&mut self, sink: Sink) {
        self.sink = Some(sink);
    }

    /// An answer landed. A claimed id's goes to the sink (once: the claim is over); any other
    /// waits in the ring.
    pub fn land(&mut self, id: ReplyId, answer: Answer) {
        if let Some(at) = self.claims.iter().position(|c| *c == id) {
            self.claims.remove(at);
            if let Some(sink) = &self.sink {
                // Err only once the router's task is gone, at shutdown: nobody to tell.
                let _gone = sink.unbounded_send((id, answer));
            }
            return;
        }
        if self.ring.len() >= MAX_REPLIES {
            self.ring.pop_front();
        }
        self.ring.push_back((id, answer));
    }

    /// The unclaimed answer for `id`, taken out of the ring.
    pub fn take(&mut self, id: ReplyId) -> Option<Answer> {
        let at = self.ring.iter().position(|(r, _)| *r == id)?;
        self.ring.remove(at).map(|(_, answer)| answer)
    }

    /// What the router is told of the outcome of a script command it ran. A `Pending(id)` whose
    /// answer has landed already (see the module docs) is that answer, ready; any other `Pending(id)`
    /// is claimed: its answer will come to the sink. `Ready` and errors pass through. A `Pending`
    /// is only claimed when there is a sink to deliver to.
    #[cfg(any(unix, test))]
    pub fn claim_outcome(
        &mut self,
        outcome: Result<Outcome<Value>, EngineError>,
    ) -> Result<Outcome<Value>, EngineError> {
        let Ok(Outcome::Pending(id)) = outcome else {
            return outcome;
        };
        match self.take(id) {
            Some(answer) => answer.map(Outcome::Ready),
            None => {
                if self.sink.is_some() {
                    if self.claims.len() >= MAX_CLAIMS {
                        self.claims.pop_front();
                    }
                    self.claims.push_back(id);
                }
                Ok(Outcome::Pending(id))
            }
        }
    }

    /// How many ids are claimed and still waiting for their answer.
    #[cfg(test)]
    pub fn claimed(&self) -> usize {
        self.claims.len()
    }

    /// The unclaimed answers, oldest first.
    #[cfg(test)]
    pub fn iter(&self) -> impl Iterator<Item = &(ReplyId, Answer)> {
        self.ring.iter()
    }

    #[cfg(test)]
    pub fn unclaimed(&self) -> usize {
        self.ring.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::channel::mpsc::{UnboundedReceiver, unbounded};

    fn with_sink() -> (Replies, UnboundedReceiver<(ReplyId, Answer)>) {
        let (tx, rx) = unbounded();
        let mut replies = Replies::default();
        replies.set_sink(tx);
        (replies, rx)
    }

    #[test]
    fn the_ring_keeps_the_newest_unclaimed_answers() {
        let mut replies = Replies::default();
        for i in 0..300_u64 {
            replies.land(ReplyId(i), Ok(Value::Null));
        }
        assert_eq!(replies.unclaimed(), MAX_REPLIES);
        assert_eq!(
            replies.iter().next().map(|(r, _)| *r),
            Some(ReplyId(300 - 256))
        );
        // Taken out by id, once; an evicted one is gone.
        assert_eq!(replies.take(ReplyId(299)), Some(Ok(Value::Null)));
        assert_eq!(replies.take(ReplyId(299)), None);
        assert_eq!(replies.take(ReplyId(0)), None);
        assert_eq!(replies.unclaimed(), MAX_REPLIES - 1);
    }

    #[test]
    fn a_claimed_answer_goes_to_the_sink_and_never_to_the_ring() {
        let (mut replies, mut rx) = with_sink();
        let out = replies.claim_outcome(Ok(Outcome::Pending(ReplyId(5))));
        assert!(matches!(out, Ok(Outcome::Pending(ReplyId(5)))));
        assert_eq!(replies.claimed(), 1);
        replies.land(ReplyId(5), Ok(Value::from("five")));
        assert_eq!(
            rx.try_recv().ok(),
            Some((ReplyId(5), Ok(Value::from("five"))))
        );
        assert_eq!(replies.claimed(), 0);
        assert_eq!(replies.unclaimed(), 0);
        // The claim is over: a second answer for the id is the ring's like any other.
        replies.land(ReplyId(5), Ok(Value::Null));
        assert!(rx.try_recv().is_err());
        assert_eq!(replies.unclaimed(), 1);
    }

    /// F4: more than `MAX_REPLIES` other answers land while a claimed request waits, and its
    /// answer, which landed first of all, still reaches the sink.
    #[test]
    fn a_claimed_answer_is_never_evicted() {
        let (mut replies, mut rx) = with_sink();
        replies
            .claim_outcome(Ok(Outcome::Pending(ReplyId(1))))
            .unwrap();
        // Its answer lands, then far more than the ring holds.
        replies.land(ReplyId(1), Ok(Value::from("mine")));
        for i in 100..100 + 3 * u64::try_from(MAX_REPLIES).unwrap() {
            replies.land(ReplyId(i), Ok(Value::Null));
        }
        assert_eq!(replies.unclaimed(), MAX_REPLIES);
        assert_eq!(
            rx.try_recv().ok(),
            Some((ReplyId(1), Ok(Value::from("mine"))))
        );
    }

    #[test]
    fn an_answer_that_landed_before_the_claim_is_ready_at_once() {
        let (mut replies, mut rx) = with_sink();
        // Lands inside `execute`, before it returns the id.
        replies.land(ReplyId(7), Ok(Value::from("early")));
        let out = replies.claim_outcome(Ok(Outcome::Pending(ReplyId(7))));
        assert!(matches!(out, Ok(Outcome::Ready(v)) if v == "early"));
        assert_eq!(replies.claimed(), 0);
        assert_eq!(replies.unclaimed(), 0);
        assert!(rx.try_recv().is_err());
        // An early failure is the failure.
        replies.land(
            ReplyId(8),
            Err(EngineError::new(
                emblem_primitives::ErrorCode::Timeout,
                "slow",
            )),
        );
        let out = replies.claim_outcome(Ok(Outcome::Pending(ReplyId(8))));
        assert_eq!(out.unwrap_err().message, "slow");
        // Ready and errors pass through and claim nothing.
        let ready = replies.claim_outcome(Ok(Outcome::Ready(Value::from(1))));
        assert!(matches!(ready, Ok(Outcome::Ready(v)) if v == 1));
        let failed = replies.claim_outcome(Err(EngineError::new(
            emblem_primitives::ErrorCode::NotFound,
            "none",
        )));
        assert!(failed.is_err());
        assert_eq!(replies.claimed(), 0);
    }

    #[test]
    fn the_window_still_takes_its_own_answers_while_the_router_waits() {
        let (mut replies, mut rx) = with_sink();
        replies
            .claim_outcome(Ok(Outcome::Pending(ReplyId(1))))
            .unwrap();
        // The window's own pending command (find, say) is not claimed.
        replies.land(ReplyId(2), Ok(Value::from("find")));
        replies.land(ReplyId(1), Ok(Value::from("script")));
        assert_eq!(replies.take(ReplyId(2)), Some(Ok(Value::from("find"))));
        assert_eq!(replies.take(ReplyId(1)), None);
        assert_eq!(
            rx.try_recv().ok(),
            Some((ReplyId(1), Ok(Value::from("script"))))
        );
    }

    /// A claim whose answer never comes (a bug in the engine) must not stay for ever: at most
    /// `MAX_CLAIMS` are held, and the oldest is let go beyond that (its answer, if it ever came, would
    /// be an unclaimed one in the ring).
    #[test]
    fn claims_are_bounded_and_the_oldest_is_let_go() {
        let (mut replies, mut rx) = with_sink();
        let total = u64::try_from(MAX_CLAIMS).unwrap() + 44;
        for id in 1..=total {
            let out = replies.claim_outcome(Ok(Outcome::Pending(ReplyId(id))));
            assert!(matches!(out, Ok(Outcome::Pending(_))));
        }
        assert_eq!(replies.claimed(), MAX_CLAIMS);
        // The 44 oldest are not claimed any more: their answers wait in the ring; the newest still go
        // to the router.
        replies.land(ReplyId(1), Ok(Value::from("old")));
        assert!(rx.try_recv().is_err());
        assert_eq!(replies.unclaimed(), 1);
        replies.land(ReplyId(total), Ok(Value::from("new")));
        assert_eq!(
            rx.try_recv().ok(),
            Some((ReplyId(total), Ok(Value::from("new"))))
        );
        assert_eq!(replies.claimed(), MAX_CLAIMS - 1);
    }

    #[test]
    fn without_a_sink_nothing_is_claimed() {
        // The socket is off: a pending answer for a window command stays in the ring.
        let mut replies = Replies::default();
        let out = replies.claim_outcome(Ok(Outcome::Pending(ReplyId(3))));
        assert!(matches!(out, Ok(Outcome::Pending(ReplyId(3)))));
        assert_eq!(replies.claimed(), 0);
        replies.land(ReplyId(3), Ok(Value::Null));
        assert_eq!(replies.unclaimed(), 1);
    }
}
