//! `Strip`: the row of tabs, which one is selected, and the tabs that were closed.
//!
//! Rules the strip keeps (they hold after every method here):
//! - pinned tabs come first;
//! - a tab id appears at most once in `tabs`;
//! - `selected` is `None` or the id of a tab in `tabs`;
//! - only the selected tab is `Life::Active`, as far as `select` and `close` go: they move the
//!   old selection from `Active` to `Background` and the new one from `Background` to `Active`.
//!   A new tab that is `Record`, `Sleeping` or `Crashed` stays so until the engine gives it a web
//!   view (`lifecycle::on_select` says when), so for that moment no tab is `Active`.
//!   In split view the partner of the selected tab is on screen too: `BrowserState::apply` makes it
//!   `Active` after the event (`settle_on_screen`), so these methods need not know the flag;
//! - the pairs of `splits` hold (`split.rs`, `Strip::pairs_hold`) once `BrowserState::apply` is done.
//!
//! The fields are public so the session and the tests can read them, but code that changes them
//! directly takes over these rules.
//!
//! `Strip` is not `Serialize` on purpose: a snapshot of the whole strip would carry private tabs
//! (R4). The session module writes a filtered copy.

use emblem_primitives::{Millis, TabId};

use super::{Hold, Life, Tab};
use crate::Persistence;

/// How many closed tabs `reopen` can bring back; the oldest are forgotten first.
pub const CLOSED_CAP: usize = 20;

/// A closed tab and where it was.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClosedTab {
    /// The tab as `reopen` brings it back: `Life::Record`, no surface, no holds, its crash reload
    /// not spent.
    pub tab: Tab,
    /// Its position in `Strip::tabs` when it was closed.
    pub index: usize,
}

/// The row of tabs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Strip {
    pub tabs: Vec<Tab>,
    pub selected: Option<TabId>,
    /// The last `CLOSED_CAP` tabs that were closed, the newest last. Private and bench tabs are
    /// not kept here (`Tab::persistence` is `Never`), so no list in the state holds a private
    /// URL after its tab is closed.
    pub closed: Vec<ClosedTab>,
    /// Split view (#28): the pairs of tabs shown side by side (`split::TabPair`). Kept in the
    /// state whatever the `split_view` flag; only a pair that holds stays (`Strip::pairs_hold`).
    pub splits: Vec<super::TabPair>,
}

impl Strip {
    /// The tab with this id.
    pub fn get(&self, id: TabId) -> Option<&Tab> {
        self.tabs.iter().find(|t| t.id == id)
    }

    pub fn get_mut(&mut self, id: TabId) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|t| t.id == id)
    }

    /// The tab with this id, open or in the closed list. `Event::persistence` uses it, because
    /// it is asked after the event has been applied.
    pub fn find(&self, id: TabId) -> Option<&Tab> {
        self.get(id)
            .or_else(|| self.closed.iter().map(|c| &c.tab).find(|t| t.id == id))
    }

    /// The position of the tab with this id.
    pub fn position(&self, id: TabId) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == id)
    }

    pub fn selected_tab(&self) -> Option<&Tab> {
        self.selected.and_then(|id| self.get(id))
    }

    /// Opens `tab` right after the selected tab, or at the end when nothing is selected. The
    /// order stays pinned-first: an unpinned tab never lands among the pins, a pinned one never
    /// after the unpinned. It does not select the tab. A tab id that is already in the strip
    /// is refused (returns false). A closed tab with the same id is no longer closed.
    pub fn insert_after_selected(&mut self, tab: Tab) -> bool {
        let after = self
            .selected
            .and_then(|id| self.position(id))
            .map_or(self.tabs.len(), |i| i + 1);
        self.insert_at(tab, after)
    }

    /// Closes the tab and returns it as it was. A private or bench tab is gone, and so is a reader
    /// (its page is runtime state that goes with it); any other one goes to `closed` for `reopen`. When the selected tab is closed, the tab that takes its
    /// place is selected (the one to its right, else the one to its left).
    pub fn close(&mut self, id: TabId) -> Option<Tab> {
        let index = self.position(id)?;
        let tab = self.tabs.remove(index);
        if tab.persistence() == Persistence::Always && !tab.is_reader() {
            let mut kept = tab.clone();
            // The list is filled by what pages did: its address is kept whole up to what the session
            // keeps (32 KiB, for 20 entries at most: Reopen Closed Tab returns to the page, not the
            // site, for the ordinary long addresses of a sign-in or a search) and as its origin
            // past that (the tab that is returned keeps what it had).
            // (An address whose origin is over the limit too leaves none: a blank tab.)
            kept.url = kept
                .url
                .and_then(|url| url.or_origin_over(crate::session::MAX_SESSION_URL_BYTES));
            kept.life = Life::dormant(kept.url.as_ref());
            kept.surface = None;
            kept.hold = Hold::default();
            kept.reload_spent = false;
            kept.loading = false;
            kept.blocked.clear();
            kept.opener = None;
            kept.dialogs.clear();
            kept.pip = false;
            self.closed.push(ClosedTab { tab: kept, index });
            if self.closed.len() > CLOSED_CAP {
                self.closed.remove(0);
            }
        }
        if self.selected == Some(id) {
            let neighbour = self
                .tabs
                .get(index)
                .or_else(|| index.checked_sub(1).and_then(|left| self.tabs.get(left)))
                .map(|t| t.id);
            self.switch_to(neighbour);
        }
        Some(tab)
    }

    /// Brings the last closed tab back at the position it had (kept inside its pinned or
    /// unpinned part) and selects it. Returns its id.
    pub fn reopen(&mut self) -> Option<TabId> {
        let ClosedTab { tab, index } = self.closed.pop()?;
        let id = tab.id;
        if !self.insert_at(tab, index) {
            return None;
        }
        self.switch_to(Some(id));
        Some(id)
    }

    /// Moves a tab so it ends at index `to`, kept inside its own part: a pinned tab stays among
    /// the pins, an unpinned one after them.
    pub fn move_to(&mut self, id: TabId, to: usize) {
        let Some(from) = self.position(id) else {
            return;
        };
        let tab = self.tabs.remove(from);
        let at = self.clamp_into_part(&tab, to);
        self.tabs.insert(at, tab);
    }

    /// Pins the tab and puts it after the other pins.
    pub fn pin(&mut self, id: TabId) {
        self.set_pinned(id, true);
    }

    /// Unpins the tab and puts it first among the unpinned.
    pub fn unpin(&mut self, id: TabId) {
        self.set_pinned(id, false);
    }

    /// Selects the tab (false if there is no such tab). The old selection, if it was `Active`,
    /// becomes `Background`; the new one, if it was `Background`, becomes `Active`. Other lives
    /// are left to the engine (`lifecycle::on_select`).
    pub fn select(&mut self, id: TabId) -> bool {
        if self.position(id).is_none() {
            return false;
        }
        self.switch_to(Some(id));
        true
    }

    /// The tab that key number `n` stands for: 1 to 8 are the first eight tabs, 9 is the last
    /// tab (not the ninth), as in other browsers; a number above 9 counts from the start. 0 and
    /// a number past the end stand for no tab. This is the number on the key (`cmd-3` is 3), so
    /// the first tab is 1.
    pub fn tab_for_index(&self, n: u8) -> Option<TabId> {
        let tab = match n {
            0 => None,
            9 => self.tabs.last(),
            n => self.tabs.get(usize::from(n - 1)),
        };
        tab.map(|t| t.id)
    }

    /// The tab after the selected one, wrapping from the last to the first; the first tab when
    /// nothing is selected.
    pub fn tab_after_selected(&self) -> Option<TabId> {
        let len = self.tabs.len();
        let at = match self.selected.and_then(|id| self.position(id)) {
            Some(i) => (i + 1).checked_rem(len),
            None => Some(0),
        };
        at.and_then(|i| self.tabs.get(i)).map(|t| t.id)
    }

    /// The tab before the selected one, wrapping from the first to the last; the last tab when
    /// nothing is selected.
    pub fn tab_before_selected(&self) -> Option<TabId> {
        let len = self.tabs.len();
        let at = match self.selected.and_then(|id| self.position(id)) {
            Some(i) => (i + len - 1).checked_rem(len),
            None => len.checked_sub(1),
        };
        at.and_then(|i| self.tabs.get(i)).map(|t| t.id)
    }

    /// `select` for the tab `tab_for_index(n)` names. Returns it.
    pub fn select_index(&mut self, n: u8) -> Option<TabId> {
        let id = self.tab_for_index(n)?;
        self.select(id).then_some(id)
    }

    /// `select` for `tab_after_selected`. Returns it.
    pub fn select_next(&mut self) -> Option<TabId> {
        let id = self.tab_after_selected()?;
        self.select(id).then_some(id)
    }

    /// `select` for `tab_before_selected`. Returns it.
    pub fn select_prev(&mut self) -> Option<TabId> {
        let id = self.tab_before_selected()?;
        self.select(id).then_some(id)
    }

    /// The person leaves the space this strip belongs to: the selected tab steps back from
    /// `Active` to `Background` (only the strip on screen has an `Active` tab), and the strip
    /// still remembers which tab it was (`selected`), for `arrive`.
    pub fn leave(&mut self) {
        if let Some(tab) = self.selected.and_then(|id| self.get_mut(id))
            && tab.life == Life::Active
        {
            tab.life = Life::Background;
        }
    }

    /// The person comes back to the space this strip belongs to: the remembered tab, if it has a
    /// view, is the one on screen (`Active`). A tab without one stays as it is: the engine wakes
    /// it (`lifecycle::on_select`).
    pub fn arrive(&mut self) {
        if let Some(tab) = self.selected.and_then(|id| self.get_mut(id))
            && tab.life == Life::Background
        {
            tab.life = Life::Active;
        }
    }

    /// Takes the tab out of the strip and returns it as it is, for a move to another strip (it is
    /// not a closed tab: it is not put on `closed`). When it was the selected tab, the one to its
    /// right is selected, else the one to its left, as a close does.
    pub fn take(&mut self, id: TabId) -> Option<Tab> {
        let index = self.position(id)?;
        let tab = self.tabs.remove(index);
        if self.selected == Some(id) {
            let neighbour = self
                .tabs
                .get(index)
                .or_else(|| index.checked_sub(1).and_then(|left| self.tabs.get(left)))
                .map(|t| t.id);
            self.switch_to(neighbour);
        }
        Some(tab)
    }

    /// Puts a tab that came from another strip at the end of the pins when it is a pin, at the end
    /// of the strip otherwise. It does not select the tab. A tab id that is open already is refused
    /// (false).
    pub fn push_moved(&mut self, tab: Tab) -> bool {
        self.insert_at(tab, usize::MAX)
    }

    /// Records that the tab was in use at `now`. A time before the tab's last use is taken as
    /// it is: the clock moved, and the tab counts from the new reading.
    pub fn touch(&mut self, id: TabId, now: Millis) {
        if let Some(tab) = self.get_mut(id) {
            tab.last_used = now;
        }
    }

    /// Opens `tab` at `index`, moved into its own part of the strip. Refuses a tab id that is
    /// already open.
    pub(super) fn insert_at(&mut self, tab: Tab, index: usize) -> bool {
        if self.position(tab.id).is_some() {
            return false;
        }
        self.closed.retain(|c| c.tab.id != tab.id);
        let at = self.clamp_into_part(&tab, index);
        self.tabs.insert(at, tab);
        true
    }

    /// `index` moved to where `tab` may be inserted into the strip as it is now: among the pins
    /// for a pinned tab, after them for any other. `tab` is not in `tabs`.
    pub(super) fn clamp_into_part(&self, tab: &Tab, index: usize) -> usize {
        let pins = self.tabs.iter().filter(|t| t.pinned).count();
        if tab.pinned {
            index.min(pins)
        } else {
            index.max(pins).min(self.tabs.len())
        }
    }

    /// Pins or unpins the tab and moves it to the edge between the two parts.
    fn set_pinned(&mut self, id: TabId, pinned: bool) {
        let Some(from) = self.position(id) else {
            return;
        };
        if self.tabs[from].pinned == pinned {
            return;
        }
        let mut tab = self.tabs.remove(from);
        tab.pinned = pinned;
        let pins = self.tabs.iter().filter(|t| t.pinned).count();
        self.tabs.insert(pins, tab);
    }

    /// Makes `next` the selection: the old selection steps back from `Active` to `Background`,
    /// the new one steps up from `Background` to `Active`.
    fn switch_to(&mut self, next: Option<TabId>) {
        if let Some(old) = self.selected.and_then(|id| self.get_mut(id))
            && old.life == Life::Active
        {
            old.life = Life::Background;
        }
        if let Some(new) = next.and_then(|id| self.get_mut(id))
            && new.life == Life::Background
        {
            new.life = Life::Active;
        }
        self.selected = next;
    }
}

#[cfg(test)]
mod tests {
    use super::super::fixtures::*;
    use super::*;

    /// Tabs 1 to `n` in order, none selected, all `Record`.
    fn strip_of(n: u64) -> Strip {
        strip((1..=n).map(|i| tab(i, Life::Record, 0)).collect(), None)
    }

    fn pinned(mut t: Tab) -> Tab {
        t.pinned = true;
        t
    }

    #[test]
    fn pins_stay_first_on_move() {
        // 1 and 2 are pinned; 3, 4, 5 are not.
        let mut s = strip(
            vec![
                pinned(tab(1, Life::Record, 0)),
                pinned(tab(2, Life::Record, 0)),
                tab(3, Life::Record, 0),
                tab(4, Life::Record, 0),
                tab(5, Life::Record, 0),
            ],
            None,
        );
        // An unpinned tab dragged to the front stops behind the pins.
        s.move_to(TabId(5), 0);
        assert_eq!(ids(&s), [1, 2, 5, 3, 4]);
        // A pinned tab dragged to the end stops at the end of the pins.
        s.move_to(TabId(1), 4);
        assert_eq!(ids(&s), [2, 1, 5, 3, 4]);
        // A move inside the right part is exact.
        s.move_to(TabId(4), 2);
        assert_eq!(ids(&s), [2, 1, 4, 5, 3]);
        s.move_to(TabId(2), 1);
        assert_eq!(ids(&s), [1, 2, 4, 5, 3]);
        // Past the end clamps to the end; an unknown tab does nothing.
        s.move_to(TabId(1), 99);
        assert_eq!(ids(&s), [2, 1, 4, 5, 3]);
        s.move_to(TabId(4), 99);
        assert_eq!(ids(&s), [2, 1, 5, 3, 4]);
        s.move_to(TabId(42), 0);
        assert_eq!(ids(&s), [2, 1, 5, 3, 4]);
        assert!(s.tabs[..2].iter().all(|t| t.pinned));
        assert!(s.tabs[2..].iter().all(|t| !t.pinned));
    }

    #[test]
    fn pin_and_unpin_move_the_tab_to_the_edge_of_the_pins() {
        let mut s = strip_of(5);
        s.pin(TabId(4));
        assert_eq!(ids(&s), [4, 1, 2, 3, 5]);
        s.pin(TabId(2));
        assert_eq!(ids(&s), [4, 2, 1, 3, 5]);
        // Pinning a pinned tab changes nothing.
        s.pin(TabId(4));
        assert_eq!(ids(&s), [4, 2, 1, 3, 5]);
        s.unpin(TabId(4));
        assert_eq!(ids(&s), [2, 4, 1, 3, 5]);
        assert!(!s.get(TabId(4)).unwrap().pinned);
        s.unpin(TabId(4));
        s.pin(TabId(42));
        assert_eq!(ids(&s), [2, 4, 1, 3, 5]);
    }

    #[test]
    fn select_index_9_is_last() {
        let mut s = strip_of(12);
        assert_eq!(s.select_index(9), Some(TabId(12)));
        assert_eq!(s.selected, Some(TabId(12)));
        // The other numbers are positions, counted from 1.
        assert_eq!(s.select_index(1), Some(TabId(1)));
        assert_eq!(s.select_index(8), Some(TabId(8)));
        // With fewer than 9 tabs, 9 is still the last one.
        let mut small = strip_of(3);
        assert_eq!(small.select_index(9), Some(TabId(3)));
        assert_eq!(small.select_index(2), Some(TabId(2)));
        // No tab behind the number: nothing happens.
        assert_eq!(small.select_index(5), None);
        assert_eq!(small.selected, Some(TabId(2)));
        assert_eq!(Strip::default().select_index(9), None);
    }

    #[test]
    fn select_index_numbers_tabs_from_one() {
        let mut s = strip_of(3);
        assert_eq!(s.select_index(0), None);
        assert_eq!(s.selected, None);
        assert_eq!(s.select_index(1), Some(TabId(1)));
        assert_eq!(s.tab_for_index(3), Some(TabId(3)));
        // Asking does not select.
        assert_eq!(s.selected, Some(TabId(1)));
    }

    #[test]
    fn select_next_and_prev_wrap() {
        let mut s = strip_of(3);
        // Nothing selected: next is the first tab, prev the last.
        assert_eq!(s.select_next(), Some(TabId(1)));
        assert_eq!(s.select_next(), Some(TabId(2)));
        assert_eq!(s.select_next(), Some(TabId(3)));
        assert_eq!(s.select_next(), Some(TabId(1)));
        assert_eq!(s.select_prev(), Some(TabId(3)));
        assert_eq!(s.select_prev(), Some(TabId(2)));
        let mut fresh = strip_of(3);
        assert_eq!(fresh.select_prev(), Some(TabId(3)));
        assert_eq!(Strip::default().select_next(), None);
        assert_eq!(Strip::default().select_prev(), None);
        // A strip of one wraps onto itself.
        let mut one = strip_of(1);
        one.select(TabId(1));
        assert_eq!(one.select_next(), Some(TabId(1)));
        assert_eq!(one.select_prev(), Some(TabId(1)));
    }

    #[test]
    fn select_ignores_an_unknown_tab() {
        let mut s = strip_of(2);
        assert!(s.select(TabId(2)));
        assert!(!s.select(TabId(9)));
        assert_eq!(s.selected, Some(TabId(2)));
    }

    #[test]
    fn select_moves_active_between_tabs_with_a_view_only() {
        let mut s = strip(
            vec![
                tab(1, Life::Active, 0),
                tab(2, Life::Background, 0),
                tab(3, Life::Sleeping, 0),
                tab(4, Life::Record, 0),
                tab(
                    5,
                    Life::Crashed {
                        auto_reloaded: true,
                    },
                    0,
                ),
            ],
            Some(1),
        );
        let life = |s: &Strip, id| s.get(TabId(id)).unwrap().life;
        // Background to Active at once: it already has a view.
        s.select(TabId(2));
        assert_eq!(life(&s, 1), Life::Background);
        assert_eq!(life(&s, 2), Life::Active);
        // A dormant tab keeps its life until the engine wakes it; the old one still steps back.
        s.select(TabId(3));
        assert_eq!(life(&s, 2), Life::Background);
        assert_eq!(life(&s, 3), Life::Sleeping);
        s.select(TabId(4));
        assert_eq!(life(&s, 3), Life::Sleeping);
        assert_eq!(life(&s, 4), Life::Record);
        s.select(TabId(5));
        assert_eq!(
            life(&s, 5),
            Life::Crashed {
                auto_reloaded: true
            }
        );
        // Selecting the selected tab again changes nothing.
        s.select(TabId(5));
        assert_eq!(
            life(&s, 5),
            Life::Crashed {
                auto_reloaded: true
            }
        );
        assert_eq!(life(&s, 1), Life::Background);
    }

    #[test]
    fn insert_goes_after_the_selected_tab() {
        let mut s = strip_of(3);
        s.select(TabId(2));
        assert!(s.insert_after_selected(tab(10, Life::Record, 0)));
        assert_eq!(ids(&s), [1, 2, 10, 3]);
        // It is not selected by being inserted.
        assert_eq!(s.selected, Some(TabId(2)));
        // Nothing selected: at the end.
        let mut none = strip_of(2);
        none.insert_after_selected(tab(10, Life::Record, 0));
        assert_eq!(ids(&none), [1, 2, 10]);
        // An id that is already there is refused.
        assert!(!s.insert_after_selected(tab(3, Life::Record, 0)));
        assert_eq!(ids(&s), [1, 2, 10, 3]);
    }

    #[test]
    fn insert_keeps_pins_first() {
        let mut s = strip(
            vec![
                pinned(tab(1, Life::Record, 0)),
                pinned(tab(2, Life::Record, 0)),
                tab(3, Life::Record, 0),
            ],
            Some(1),
        );
        // After a pinned tab, but not among the pins.
        s.insert_after_selected(tab(10, Life::Record, 0));
        assert_eq!(ids(&s), [1, 2, 10, 3]);
        // A pinned tab opened after an unpinned selection stays with the pins.
        s.select(TabId(3));
        s.insert_after_selected(pinned(tab(11, Life::Record, 0)));
        assert_eq!(ids(&s), [1, 2, 11, 10, 3]);
        assert!(s.tabs[..3].iter().all(|t| t.pinned));
    }

    #[test]
    fn close_selected_selects_the_right_neighbour_then_the_left() {
        let mut s = strip(
            vec![
                tab(1, Life::Background, 0),
                tab(2, Life::Active, 0),
                tab(3, Life::Background, 0),
            ],
            Some(2),
        );
        let closed = s.close(TabId(2)).unwrap();
        assert_eq!(closed.id, TabId(2));
        assert_eq!(ids(&s), [1, 3]);
        assert_eq!(s.selected, Some(TabId(3)));
        // The neighbour had a view, so it is Active now.
        assert_eq!(s.get(TabId(3)).unwrap().life, Life::Active);
        // The last tab: its left neighbour.
        s.close(TabId(3));
        assert_eq!(s.selected, Some(TabId(1)));
        assert_eq!(s.get(TabId(1)).unwrap().life, Life::Active);
        // The only tab: nothing is selected.
        s.close(TabId(1));
        assert_eq!(s.selected, None);
        assert!(s.tabs.is_empty());
        assert_eq!(s.close(TabId(1)), None);
    }

    #[test]
    fn close_of_another_tab_keeps_the_selection() {
        let mut s = strip_of(4);
        s.select(TabId(4));
        s.close(TabId(1));
        assert_eq!(s.selected, Some(TabId(4)));
        assert_eq!(ids(&s), [2, 3, 4]);
    }

    #[test]
    fn reopen_restores_position() {
        let mut s = strip_of(5);
        s.select(TabId(5));
        let mut t = s.get(TabId(3)).unwrap().clone();
        t.url = Some(url("https://example.com/three"));
        t.title = "Three".to_owned();
        s.tabs[2] = t;
        s.close(TabId(3));
        assert_eq!(ids(&s), [1, 2, 4, 5]);
        assert_eq!(s.reopen(), Some(TabId(3)));
        assert_eq!(ids(&s), [1, 2, 3, 4, 5]);
        let back = s.get(TabId(3)).unwrap();
        assert_eq!(back.title, "Three");
        assert_eq!(back.url, Some(url("https://example.com/three")));
        // It is the selected tab, like in other browsers.
        assert_eq!(s.selected, Some(TabId(3)));
        // Nothing left to reopen.
        assert_eq!(s.reopen(), None);
    }

    #[test]
    fn reopen_brings_tabs_back_newest_first_and_clamps_the_position() {
        let mut s = strip_of(5);
        s.close(TabId(5)); // index 4
        s.close(TabId(2)); // index 1
        s.close(TabId(1)); // index 0
        assert_eq!(ids(&s), [3, 4]);
        assert_eq!(s.reopen(), Some(TabId(1)));
        assert_eq!(s.reopen(), Some(TabId(2)));
        assert_eq!(ids(&s), [1, 2, 3, 4]);
        // Index 4 is past the end now: it goes to the end.
        assert_eq!(s.reopen(), Some(TabId(5)));
        assert_eq!(ids(&s), [1, 2, 3, 4, 5]);
    }

    #[test]
    fn a_reopened_tab_is_a_record_without_a_view() {
        let mut busy = tab(2, Life::Background, 500);
        busy.hold.audio = true;
        let mut s = strip(vec![tab(1, Life::Active, 0), busy], Some(1));
        let closed = s.close(TabId(2)).unwrap();
        // The caller gets the tab as it was ...
        assert_eq!(closed.life, Life::Background);
        assert!(closed.surface.is_some());
        // ... but it comes back with no view and no hold.
        s.reopen();
        let back = s.get(TabId(2)).unwrap();
        assert_eq!(back.life, Life::Record);
        assert_eq!(back.surface, None);
        assert!(!back.hold.any());
        assert_eq!(back.last_used, Millis(500));
    }

    #[test]
    fn a_closed_internal_page_comes_back_as_an_internal_page() {
        let mut settings = tab(2, Life::Internal, 0);
        settings.url = Some(url("emblem://settings"));
        let mut s = strip(vec![tab(1, Life::Active, 0), settings], Some(2));
        s.close(TabId(2));
        assert_eq!(s.closed[0].tab.life, Life::Internal);
        s.reopen();
        assert_eq!(s.get(TabId(2)).unwrap().life, Life::Internal);
        assert_eq!(s.get(TabId(2)).unwrap().surface, None);
    }

    #[test]
    fn a_closed_reader_is_not_kept_for_reopen() {
        // Its page is runtime state (the kept HTML goes with the tab): coming back as an empty
        // page, or as an internal page the window cannot draw, would be worse than staying closed.
        let mut reader = tab(2, Life::Background, 0);
        reader.url = Some(url("emblem://reader?tab=1"));
        let mut s = strip(vec![tab(1, Life::Active, 0), reader], Some(1));
        assert!(s.close(TabId(2)).is_some());
        assert!(s.closed.is_empty());
        assert_eq!(s.reopen(), None);
    }

    #[test]
    fn reopen_keeps_pins_first() {
        let mut s = strip(
            vec![
                pinned(tab(1, Life::Record, 0)),
                pinned(tab(2, Life::Record, 0)),
                tab(3, Life::Record, 0),
            ],
            None,
        );
        s.close(TabId(2)); // index 1
        s.unpin(TabId(1));
        // Tab 1 is no longer pinned; the closed pinned tab goes back among the (now zero) pins.
        assert_eq!(s.reopen(), Some(TabId(2)));
        assert_eq!(ids(&s), [2, 1, 3]);
        assert!(s.get(TabId(2)).unwrap().pinned);
    }

    /// WA-4: the closed list keeps what the session keeps (32 KiB; it has 20 entries), so Reopen Closed
    /// Tab returns to the page for the ordinary long addresses (a sign-in or a search results page of
    /// 3 KiB), and to the site for one past that.
    #[test]
    fn a_closed_tab_keeps_an_address_up_to_what_the_session_keeps() {
        use crate::session::MAX_SESSION_URL_BYTES;
        use emblem_primitives::SiteUrl;
        let head = "https://closed.example:8443/";
        let at = |len: usize| format!("{head}{}", "x".repeat(len - head.len()));
        // A 3 KiB address: closed and reopened, it is the same page.
        let mut s = strip_of(1);
        let page = SiteUrl::parse(&at(3 * 1024)).unwrap();
        s.get_mut(TabId(1)).unwrap().url = Some(page.clone());
        s.close(TabId(1));
        assert_eq!(s.reopen(), Some(TabId(1)));
        assert_eq!(s.get(TabId(1)).unwrap().url, Some(page));
        // The limit: 32 KiB stays whole, one byte more and 20 MiB are the site.
        let mut s = strip_of(3);
        for (id, len) in [
            (1, MAX_SESSION_URL_BYTES),
            (2, MAX_SESSION_URL_BYTES + 1),
            (3, 20 << 20),
        ] {
            s.get_mut(TabId(id)).unwrap().url = Some(SiteUrl::parse(&at(len)).unwrap());
            s.close(TabId(id));
        }
        let kept: Vec<usize> = s
            .closed
            .iter()
            .map(|c| c.tab.url.as_ref().map_or(0, |u| u.as_str().len()))
            .collect();
        assert_eq!(kept, [MAX_SESSION_URL_BYTES, head.len(), head.len()]);
        // The tab that was closed is returned as it was: only the list's copy is cut.
        let mut s = strip_of(1);
        let long = at(100_000);
        s.get_mut(TabId(1)).unwrap().url = Some(SiteUrl::parse(&long).unwrap());
        let gone = s.close(TabId(1)).unwrap();
        assert_eq!(gone.url.as_ref().map(SiteUrl::as_str), Some(long.as_str()));
    }

    /// WA-3: a tab on an address with a 20 MiB host (pasted or scripted: it cannot resolve) is closed:
    /// its origin is as long as the address, so the closed list keeps no address for it (reopened, it
    /// is a blank tab), and the tab that is returned keeps what it had.
    #[test]
    fn a_closed_tab_with_a_20_mib_host_keeps_no_address() {
        use emblem_primitives::SiteUrl;
        let mut s = strip_of(1);
        let long = format!("https://{}.test/", "a".repeat(20 << 20));
        s.get_mut(TabId(1)).unwrap().url = Some(SiteUrl::parse(&long).unwrap());
        let gone = s.close(TabId(1)).unwrap();
        assert_eq!(
            gone.url.as_ref().map(|u| u.as_str().len()),
            Some(long.len())
        );
        assert_eq!(s.closed.len(), 1);
        assert_eq!(s.closed[0].tab.url, None);
        assert_eq!(s.reopen(), Some(TabId(1)));
        assert_eq!(s.get(TabId(1)).unwrap().url, None);
    }

    #[test]
    fn the_closed_list_keeps_the_last_twenty() {
        let mut s = strip_of(30);
        for i in 1..=25 {
            s.close(TabId(i));
        }
        assert_eq!(s.closed.len(), CLOSED_CAP);
        // The five oldest (1 to 5) were forgotten; the newest comes back first.
        assert_eq!(s.closed.first().unwrap().tab.id, TabId(6));
        assert_eq!(s.reopen(), Some(TabId(25)));
        for _ in 0..19 {
            s.reopen();
        }
        assert_eq!(s.reopen(), None);
        assert!(s.get(TabId(6)).is_some());
        assert!(s.get(TabId(5)).is_none());
    }

    #[test]
    fn private_and_bench_tabs_are_not_kept_when_closed() {
        let mut private = tab(2, Life::Background, 0);
        private.private = true;
        private.url = Some(url("https://private-marker.test/"));
        let mut bench = tab(3, Life::Background, 0);
        bench.origin = super::super::TabOrigin::Bench;
        let mut s = strip(vec![tab(1, Life::Active, 0), private, bench], Some(1));
        assert!(s.close(TabId(2)).is_some());
        assert!(s.close(TabId(3)).is_some());
        assert!(s.closed.is_empty());
        assert_eq!(s.reopen(), None);
        assert!(s.find(TabId(2)).is_none());
    }

    #[test]
    fn find_looks_in_the_closed_list_too() {
        let mut s = strip_of(2);
        s.close(TabId(1));
        assert!(s.get(TabId(1)).is_none());
        assert_eq!(s.find(TabId(1)).unwrap().id, TabId(1));
        assert_eq!(s.find(TabId(2)).unwrap().id, TabId(2));
        assert!(s.find(TabId(3)).is_none());
    }

    #[test]
    fn inserting_a_closed_tab_again_removes_it_from_the_closed_list() {
        let mut s = strip_of(3);
        let t = s.close(TabId(2)).unwrap();
        assert_eq!(s.closed.len(), 1);
        s.insert_after_selected(t);
        assert!(s.closed.is_empty());
        assert_eq!(s.reopen(), None);
    }

    #[test]
    fn touch_sets_the_last_use() {
        let mut s = strip_of(2);
        s.touch(TabId(2), Millis(5000));
        assert_eq!(s.get(TabId(2)).unwrap().last_used, Millis(5000));
        assert_eq!(s.get(TabId(1)).unwrap().last_used, Millis(0));
        // A reading before the old one is taken as it is.
        s.touch(TabId(2), Millis(10));
        assert_eq!(s.get(TabId(2)).unwrap().last_used, Millis(10));
        s.touch(TabId(9), Millis(1));
    }

    #[test]
    fn closed_tabs_were_persistable() {
        let mut s = strip_of(2);
        s.close(TabId(1));
        assert!(
            s.closed.iter().all(
                |c| c.tab.persistence() == Persistence::Always && c.tab.hold == Hold::default()
            )
        );
    }
    #[test]
    fn leaving_steps_the_selected_tab_back_and_keeps_the_selection() {
        let mut s = strip(
            vec![tab(1, Life::Background, 0), tab(2, Life::Active, 0)],
            Some(2),
        );
        s.leave();
        assert_eq!(s.selected, Some(TabId(2)), "the strip remembers it");
        assert_eq!(s.get(TabId(2)).unwrap().life, Life::Background);
        // A selected tab with no view is left as it is, and so is a strip with no selection.
        let mut asleep = strip(vec![tab(1, Life::Sleeping, 0)], Some(1));
        asleep.leave();
        assert_eq!(asleep.get(TabId(1)).unwrap().life, Life::Sleeping);
        let mut none = strip_of(2);
        none.leave();
        assert!(none.tabs.iter().all(|t| t.life == Life::Record));
    }

    #[test]
    fn arriving_makes_the_remembered_tab_active_when_it_has_a_view() {
        let mut s = strip(
            vec![tab(1, Life::Background, 0), tab(2, Life::Background, 0)],
            Some(2),
        );
        s.arrive();
        assert_eq!(s.get(TabId(2)).unwrap().life, Life::Active);
        assert_eq!(s.get(TabId(1)).unwrap().life, Life::Background);
        // No view: the engine wakes it, this does not.
        let mut record = strip(vec![tab(1, Life::Record, 0)], Some(1));
        record.arrive();
        assert_eq!(record.get(TabId(1)).unwrap().life, Life::Record);
    }

    #[test]
    fn take_removes_a_tab_without_listing_it_closed_and_selects_a_neighbour() {
        let mut s = strip(
            vec![
                tab(1, Life::Background, 0),
                tab(2, Life::Active, 0),
                tab(3, Life::Background, 0),
            ],
            Some(2),
        );
        let taken = s.take(TabId(2)).unwrap();
        assert_eq!(taken.id, TabId(2));
        assert!(s.closed.is_empty(), "a tab that moved is not a closed tab");
        assert_eq!(ids(&s), [1, 3]);
        assert_eq!(
            s.selected,
            Some(TabId(3)),
            "the right neighbour, as a close"
        );
        assert_eq!(s.get(TabId(3)).unwrap().life, Life::Active);
        assert!(s.take(TabId(9)).is_none());
        // Another tab leaving keeps the selection.
        s.take(TabId(1));
        assert_eq!(s.selected, Some(TabId(3)));
    }

    #[test]
    fn a_tab_pushed_in_lands_at_the_end_of_the_pins_or_the_end() {
        let mut s = strip(
            vec![
                pinned(tab(1, Life::Record, 0)),
                pinned(tab(2, Life::Record, 0)),
                tab(3, Life::Record, 0),
            ],
            None,
        );
        assert!(s.push_moved(pinned(tab(4, Life::Record, 0))));
        assert_eq!(ids(&s), [1, 2, 4, 3], "a pin stays a pin: after the pins");
        assert!(s.push_moved(tab(5, Life::Record, 0)));
        assert_eq!(ids(&s), [1, 2, 4, 3, 5], "any other tab: the end");
        assert!(
            !s.push_moved(tab(5, Life::Record, 0)),
            "a tab id twice is refused"
        );
        assert_eq!(s.selected, None, "pushing in selects nothing");
    }
}
