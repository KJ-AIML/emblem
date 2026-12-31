//! What the person is doing with the pages now, so that agents work around them: pure, no GPUI, no
//! clock of its own (every `now` is given).
//!
//! Looking is free: a tab an agent works in may be on screen, and the agent goes on. A click or a
//! key in its page is use (`used`): the page is the person's until they have done neither for
//! `QUIET`, or have gone to another tab (`left`). Meanwhile what a session would do in that tab waits
//! (`script::Router`), and its banner says so (`ui::agent_sheet`).
//!
//! Only the person's own input comes here (`HostView::on_page_click`, `HostView::on_key_down`): an
//! agent's clicks and keys are given to the page's view directly and pass neither. Scrolling and
//! moving the pointer are looking.
//!
//! In Emblem's own fields typing counts too, for one thing (`busy`): an agent's question that comes
//! meanwhile does not take the keyboard, nor end what is being typed.

use std::time::{Duration, Instant};

use emblem_primitives::TabId;

/// How long after their last click or key the page is still the person's: long enough to think
/// about the next word, short enough that a click made while looking costs the agent little.
pub const QUIET: Duration = Duration::from_secs(10);

/// The person's hands: there is one pair.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Person {
    /// The tab whose page they last clicked or typed in, and when.
    page: Option<(TabId, Instant)>,
    /// Their last click in a page or key anywhere in Emblem.
    last: Option<Instant>,
}

impl Person {
    /// The person clicked or typed: in the page of `tab`, or (`None`) typed somewhere else in Emblem.
    pub fn used(&mut self, tab: Option<TabId>, now: Instant) {
        self.last = Some(now);
        if let Some(tab) = tab {
            self.page = Some((tab, now));
        }
    }

    /// The tab whose page the person uses now.
    pub fn tab(&self, now: Instant) -> Option<TabId> {
        self.page
            .filter(|(_, at)| recent(*at, now))
            .map(|(tab, _)| tab)
    }

    /// The person's page went off the screen: it is free at once.
    pub fn left(&mut self) {
        self.page = None;
    }

    /// Is the person clicking or typing now, anywhere?
    pub fn busy(&self, now: Instant) -> bool {
        self.last.is_some_and(|at| recent(at, now))
    }

    /// How long until the person counts as done, if they do nothing more.
    pub fn quiet_in(&self, now: Instant) -> Option<Duration> {
        let since = now.saturating_duration_since(self.last?);
        QUIET.checked_sub(since).filter(|left| !left.is_zero())
    }
}

fn recent(at: Instant, now: Instant) -> bool {
    now.saturating_duration_since(at) < QUIET
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: TabId = TabId(1);
    const B: TabId = TabId(2);

    #[test]
    fn a_page_is_the_persons_until_they_are_quiet() {
        let start = Instant::now();
        let mut p = Person::default();
        assert_eq!((p.tab(start), p.busy(start)), (None, false));
        assert_eq!(p.quiet_in(start), None);
        p.used(Some(A), start);
        assert_eq!(p.tab(start), Some(A));
        // Every key starts the time again.
        let later = start + QUIET / 2;
        p.used(Some(A), later);
        assert_eq!(p.tab(start + QUIET), Some(A));
        assert_eq!(p.quiet_in(start + QUIET), Some(QUIET / 2));
        assert_eq!(p.tab(later + QUIET), None);
        assert!(!p.busy(later + QUIET));
        assert_eq!(p.quiet_in(later + QUIET), None);
    }

    #[test]
    fn going_to_another_page_or_tab_frees_the_first() {
        let now = Instant::now();
        let mut p = Person::default();
        p.used(Some(A), now);
        p.used(Some(B), now);
        assert_eq!(p.tab(now), Some(B), "the other page of a split");
        p.left();
        assert_eq!(p.tab(now), None);
        assert!(p.busy(now), "their hands are still on the keyboard");
    }

    #[test]
    fn typing_in_emblems_own_fields_holds_no_page() {
        let now = Instant::now();
        let mut p = Person::default();
        p.used(None, now);
        assert_eq!((p.tab(now), p.busy(now)), (None, true));
        // Nor does it keep the page they typed in before.
        p.used(Some(A), now);
        p.used(None, now + QUIET);
        assert_eq!(p.tab(now + QUIET), None);
    }
}
