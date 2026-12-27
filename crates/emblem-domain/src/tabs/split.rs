//! Split view (#28): two tabs of one strip shown side by side, a `TabPair`.
//!
//! The pair lives in its `Strip` (`Strip::splits`), so it parks with its space and will be per
//! window later (#29). The focused page is `strip.selected`; the partner is the other one.
//!
//! A pair holds while its pages are two adjacent tabs of the strip (left first), neither pinned,
//! neither an internal page nor a reader, both private or both not, and each in one pair only
//! (`Strip::pairs_hold`, run by `BrowserState::apply` after every event while some strip has a
//! pair). The pair is in the state whatever the `split_view` flag; only with the flag on is the
//! partner on screen (`Strip::on_screen`).

use emblem_primitives::{SiteUrl, TabId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{Life, Strip, Tab};

/// How the two pages of a split pair are arranged on screen (#28).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum SplitAxis {
    /// Side by side (left / right): the default.
    #[default]
    Columns,
    /// Stacked vertically (top / bottom).
    Rows,
}

impl SplitAxis {
    /// The other axis: `Columns` ↔ `Rows`.
    pub fn rotated(self) -> SplitAxis {
        match self {
            SplitAxis::Columns => SplitAxis::Rows,
            SplitAxis::Rows => SplitAxis::Columns,
        }
    }
}

/// The narrowest a page of a pair may be, in thousandths of the page area's width.
pub const PAIR_MIN: u16 = 200;
/// The widest a page of a pair may be, in thousandths of the page area's width.
pub const PAIR_MAX: u16 = 800;
/// An even split.
pub const PAIR_EVEN: u16 = 500;

/// Two tabs in a split pair. `left` is right before `right` in the strip while the pair holds
/// (`Strip::pairs_hold`). `permille` is the first page's share of the shared axis (width for
/// `Columns`, height for `Rows`), clamped to `PAIR_MIN ..= PAIR_MAX`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TabPair {
    pub left: TabId,
    pub right: TabId,
    pub permille: u16,
    pub axis: SplitAxis,
}

impl TabPair {
    /// A side-by-side (`Columns`) pair of `left` and `right` with the left page's share clamped to
    /// the limits.
    pub fn new(left: TabId, right: TabId, permille: u16) -> TabPair {
        TabPair::with_axis(left, right, permille, SplitAxis::Columns)
    }

    /// A pair of `left` and `right` on `axis` with the first page's share clamped to the limits.
    pub fn with_axis(left: TabId, right: TabId, permille: u16, axis: SplitAxis) -> TabPair {
        TabPair {
            left,
            right,
            permille: clamp_permille(permille),
            axis,
        }
    }

    /// Is `tab` one of the two pages?
    pub fn contains(&self, tab: TabId) -> bool {
        self.left == tab || self.right == tab
    }

    /// The other page of the pair, if `tab` is one of them.
    pub fn partner(&self, tab: TabId) -> Option<TabId> {
        if tab == self.left {
            Some(self.right)
        } else if tab == self.right {
            Some(self.left)
        } else {
            None
        }
    }
}

/// `permille` held to `PAIR_MIN ..= PAIR_MAX`.
pub fn clamp_permille(permille: u16) -> u16 {
    permille.clamp(PAIR_MIN, PAIR_MAX)
}

/// The tabs on screen in one strip: the focused (selected) one and, in a split, its partner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct OnScreen {
    pub focused: Option<TabId>,
    pub partner: Option<TabId>,
}

impl OnScreen {
    /// Is `tab` on screen?
    pub fn contains(&self, tab: TabId) -> bool {
        self.focused == Some(tab) || self.partner == Some(tab)
    }

    /// The tabs on screen: the focused one first.
    pub fn iter(&self) -> impl Iterator<Item = TabId> + use<> {
        self.focused.into_iter().chain(self.partner)
    }
}

impl Strip {
    /// The pair `tab` is a page of, if any.
    pub fn pair_of(&self, tab: TabId) -> Option<&TabPair> {
        self.splits.iter().find(|p| p.contains(tab))
    }

    /// The other page of the pair `tab` is in, if any (whatever the flag: `on_screen` says whether
    /// it is shown).
    pub fn partner_of(&self, tab: TabId) -> Option<TabId> {
        self.pair_of(tab).and_then(|p| p.partner(tab))
    }

    /// The pair on screen, with `split_on` the `split_view` flag: the selected tab's, while the flag
    /// is on. The window draws it; `None` draws the selected tab alone.
    pub fn shown_pair(&self, split_on: bool) -> Option<&TabPair> {
        if !split_on {
            return None;
        }
        self.selected.and_then(|id| self.pair_of(id))
    }

    /// The tabs on screen, with `split_on` the `split_view` flag: the selected tab, and its partner
    /// while the flag is on.
    pub fn on_screen(&self, split_on: bool) -> OnScreen {
        let partner = self
            .selected
            .zip(self.shown_pair(split_on))
            .and_then(|(id, pair)| pair.partner(id));
        OnScreen {
            focused: self.selected,
            partner,
        }
    }

    /// May `tab` be a page of a pair (plan decision 3)? A tab of this strip that is not pinned and
    /// is not an internal page or a reader (both have an `emblem:` address; an internal page is
    /// also `Life::Internal`).
    pub fn can_split(&self, tab: TabId) -> bool {
        self.get(tab).is_some_and(splittable)
    }

    /// Pairs `left` and `right` side by side (`Columns`) at `permille` (clamped). Refused (false,
    /// nothing changes) unless the pair would hold (`pairs_hold`): two tabs of this strip that may
    /// be split, `right` right after `left`, both private or both not, neither already in a pair.
    pub fn make_pair(&mut self, left: TabId, right: TabId, permille: u16) -> bool {
        self.make_pair_with_axis(left, right, permille, SplitAxis::Columns)
    }

    /// Pairs `left` and `right` on `axis` at `permille` (clamped); same rules as `make_pair`.
    pub fn make_pair_with_axis(
        &mut self,
        left: TabId,
        right: TabId,
        permille: u16,
        axis: SplitAxis,
    ) -> bool {
        let pair = TabPair::with_axis(left, right, permille, axis);
        if self.pair_of(left).is_some() || self.pair_of(right).is_some() || !self.holds(&pair) {
            return false;
        }
        self.splits.push(pair);
        true
    }

    /// Drops the pair `tab` is in: its two pages are plain tabs again. False when there is none.
    pub fn separate(&mut self, tab: TabId) -> bool {
        let before = self.splits.len();
        self.splits.retain(|p| !p.contains(tab));
        self.splits.len() != before
    }

    /// Swaps the two pages of the pair `tab` is in: they change places in the strip as on screen,
    /// the first page's share becomes `1000 - permille`, and the axis stays as it was. False when
    /// there is none.
    pub fn swap_pair(&mut self, tab: TabId) -> bool {
        let Some(at) = self.splits.iter().position(|p| p.contains(tab)) else {
            return false;
        };
        let TabPair {
            left,
            right,
            permille,
            axis,
        } = self.splits[at];
        if let (Some(l), Some(r)) = (self.position(left), self.position(right)) {
            self.tabs.swap(l, r);
        }
        self.splits[at] = TabPair::with_axis(right, left, PAIR_EVEN * 2 - permille, axis);
        true
    }

    /// Flips the axis (`Columns` ↔ `Rows`) of the pair `tab` is in, keeping the pages and share.
    /// False when there is none.
    pub fn rotate_pair(&mut self, tab: TabId) -> bool {
        let Some(pair) = self.splits.iter_mut().find(|p| p.contains(tab)) else {
            return false;
        };
        pair.axis = pair.axis.rotated();
        true
    }

    /// Sets the left page's share of the pair `tab` is in (clamped). False when there is none.
    pub fn resize_pair(&mut self, tab: TabId, permille: u16) -> bool {
        let Some(pair) = self.splits.iter_mut().find(|p| p.contains(tab)) else {
            return false;
        };
        pair.permille = clamp_permille(permille);
        true
    }

    /// Drops every pair that no longer holds (plan decision 3): a page closed, moved to another
    /// space, pinned, turned into an internal page or a reader, a tab put between the pages, or a
    /// pair whose page is in an earlier pair. Answers whether one was dropped.
    pub fn pairs_hold(&mut self) -> bool {
        if self.splits.is_empty() {
            return false;
        }
        let before = self.splits.len();
        let pairs = std::mem::take(&mut self.splits);
        let mut kept: Vec<TabPair> = Vec::with_capacity(pairs.len());
        for pair in pairs {
            let shared = kept
                .iter()
                .any(|k| k.contains(pair.left) || k.contains(pair.right));
            if !shared && self.holds(&pair) {
                kept.push(pair);
            }
        }
        self.splits = kept;
        self.splits.len() != before
    }

    /// Opens `tab` after the tabs on screen: right after the selected tab, or, when the selected
    /// tab is a page of the pair on screen, after that pair (plan decision 3: ⌘T, a duplicate, a
    /// pop-up or a reader never lands between the two pages). `insert_after_selected` otherwise.
    pub fn insert_after_on_screen(&mut self, tab: Tab, split_on: bool) -> bool {
        match self.shown_pair(split_on).map(|p| p.right) {
            Some(right) => {
                let after = self.position(right).map_or(self.tabs.len(), |i| i + 1);
                self.insert_at(tab, after)
            }
            None => self.insert_after_selected(tab),
        }
    }

    /// Opens `tab` right after `other`, or after the pair `other` is a page of (never between its two
    /// pages). It does not select it.
    pub fn insert_after(&mut self, tab: Tab, other: TabId) -> bool {
        let last = self.pair_of(other).map_or(other, |pair| pair.right);
        let at = self.position(last).map_or(self.tabs.len(), |i| i + 1);
        self.insert_at(tab, at)
    }

    /// `move_to` that keeps pairs whole, with split view on (plan decision 3): a page of a pair
    /// moves with its partner, in their order, so that the page named ends at `to` where it can
    /// (the pair is kept among the unpinned tabs); any other tab that would land between the two
    /// pages of a pair goes right after the pair instead.
    pub fn move_keeping_pairs(&mut self, id: TabId, to: usize) {
        let Some(pair) = self.pair_of(id).copied() else {
            self.move_to(id, to);
            self.step_out_of_pairs(id);
            return;
        };
        let (Some(l), Some(r)) = (self.position(pair.left), self.position(pair.right)) else {
            return;
        };
        if r != l + 1 {
            // Not a pair that holds: the next `pairs_hold` drops it. Move the one tab.
            self.move_to(id, to);
            return;
        }
        let right_tab = self.tabs.remove(r);
        let left_tab = self.tabs.remove(l);
        // Dragged down (`to` past the left page), the pair takes the target's place from above, as
        // one dragged tab does: its right page ends at `to`, so dropping it on the next row moves it
        // one row down, not two (the row sends the target's index, as for a single tab). Dragged up,
        // the named page ends at `to`.
        let start = if id == pair.right || to > l {
            to.saturating_sub(1)
        } else {
            to
        };
        let at = self.clamp_into_part(&left_tab, start);
        self.tabs.insert(at, right_tab);
        self.tabs.insert(at, left_tab);
        self.step_out_of_pairs_after(at + 1);
    }

    /// If the tab `id` sits between the two pages of a pair, it goes right after the pair.
    fn step_out_of_pairs(&mut self, id: TabId) {
        let Some(at) = self.position(id) else {
            return;
        };
        let Some(before) = at.checked_sub(1).and_then(|i| self.tabs.get(i)) else {
            return;
        };
        let Some(after) = self.tabs.get(at + 1) else {
            return;
        };
        let between = self
            .pair_of(before.id)
            .is_some_and(|p| p.left == before.id && p.right == after.id);
        if between {
            self.tabs.swap(at, at + 1);
        }
    }

    /// After a pair was put down with its right page at `right`: when it landed inside another
    /// pair (its left page right before, that pair's right page right after), the pair it split
    /// is put back together before it.
    fn step_out_of_pairs_after(&mut self, right: usize) {
        let Some(left) = right.checked_sub(1) else {
            return;
        };
        let (Some(before), Some(after)) = (
            left.checked_sub(1).and_then(|i| self.tabs.get(i)),
            self.tabs.get(right + 1),
        ) else {
            return;
        };
        let split_one = self
            .pair_of(before.id)
            .is_some_and(|p| p.left == before.id && p.right == after.id);
        if split_one {
            // [.. before, L, R, after ..] -> [.. before, after, L, R ..]
            let moved = self.tabs.remove(right + 1);
            self.tabs.insert(left, moved);
        }
    }

    /// Does `pair` hold in this strip as it is (other pairs aside)?
    fn holds(&self, pair: &TabPair) -> bool {
        let (Some(l), Some(r)) = (self.position(pair.left), self.position(pair.right)) else {
            return false;
        };
        let (left, right) = (&self.tabs[l], &self.tabs[r]);
        r == l + 1 && splittable(left) && splittable(right) && left.private == right.private
    }
}

/// May this tab be a page of a pair: not pinned, not an internal page, not a reader.
fn splittable(tab: &Tab) -> bool {
    !tab.pinned && tab.life != Life::Internal && !tab.url.as_ref().is_some_and(SiteUrl::is_internal)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tabs::Life;
    use crate::tabs::fixtures::{ids, strip, tab, url};

    #[test]
    fn a_pair_clamps_its_share_and_knows_its_pages() {
        let pair = TabPair::new(TabId(1), TabId(2), 50);
        assert_eq!(pair.permille, PAIR_MIN);
        assert_eq!(TabPair::new(TabId(1), TabId(2), 999).permille, PAIR_MAX);
        assert_eq!(TabPair::new(TabId(1), TabId(2), 640).permille, 640);
        assert!(pair.contains(TabId(1)) && pair.contains(TabId(2)));
        assert!(!pair.contains(TabId(3)));
        assert_eq!(pair.partner(TabId(1)), Some(TabId(2)));
        assert_eq!(pair.partner(TabId(2)), Some(TabId(1)));
        assert_eq!(pair.partner(TabId(3)), None);
    }

    fn with_url(mut t: Tab, u: &str) -> Tab {
        t.url = Some(url(u));
        t
    }

    /// Tabs 1 to `n` with addresses, all `Background`, `selected` selected.
    fn strip_of(n: u64, selected: u64) -> Strip {
        strip(
            (1..=n)
                .map(|i| {
                    with_url(
                        tab(i, Life::Background, 0),
                        &format!("https://t{i}.example/"),
                    )
                })
                .collect(),
            Some(selected),
        )
    }

    #[test]
    fn a_pair_is_made_only_of_two_adjacent_tabs_that_may_be_split() {
        let mut s = strip_of(5, 2);
        // Not adjacent, the wrong order, the same tab, a tab that is not there.
        assert!(!s.make_pair(TabId(1), TabId(3), PAIR_EVEN));
        assert!(!s.make_pair(TabId(3), TabId(2), PAIR_EVEN));
        assert!(!s.make_pair(TabId(2), TabId(2), PAIR_EVEN));
        assert!(!s.make_pair(TabId(5), TabId(9), PAIR_EVEN));
        assert!(s.splits.is_empty());
        assert!(s.make_pair(TabId(2), TabId(3), 900));
        assert_eq!(s.splits, [TabPair::new(TabId(2), TabId(3), PAIR_MAX)]);
        // Each tab is in one pair only.
        assert!(!s.make_pair(TabId(3), TabId(4), PAIR_EVEN));
        assert!(!s.make_pair(TabId(1), TabId(2), PAIR_EVEN));
        assert_eq!(s.pair_of(TabId(3)), s.splits.first());
        assert_eq!(s.partner_of(TabId(2)), Some(TabId(3)));
        assert_eq!(s.partner_of(TabId(4)), None);
        // A pin, an internal page, a reader, a private tab next to a normal one: refused.
        let mut s = strip_of(8, 1);
        s.tabs[0].pinned = true;
        assert!(!s.make_pair(TabId(1), TabId(2), PAIR_EVEN));
        s.tabs[2].url = Some(url("emblem://settings"));
        s.tabs[2].life = Life::Internal;
        assert!(!s.make_pair(TabId(3), TabId(4), PAIR_EVEN));
        s.tabs[4].url = Some(url("emblem://reader?tab=1"));
        assert!(!s.can_split(TabId(5)));
        assert!(!s.make_pair(TabId(5), TabId(6), PAIR_EVEN));
        s.tabs[6].private = true;
        assert!(!s.make_pair(TabId(6), TabId(7), PAIR_EVEN));
        s.tabs[7].private = true;
        assert!(
            s.make_pair(TabId(7), TabId(8), PAIR_EVEN),
            "two private tabs"
        );
        // A blank tab may be split.
        let mut blank = strip(
            vec![tab(1, Life::Active, 0), tab(2, Life::Record, 0)],
            Some(1),
        );
        assert!(blank.make_pair(TabId(1), TabId(2), PAIR_EVEN));
    }

    #[test]
    fn on_screen_is_the_selected_tab_and_its_partner_with_the_flag_on() {
        let mut s = strip_of(4, 2);
        assert!(s.make_pair(TabId(2), TabId(3), PAIR_EVEN));
        let on = s.on_screen(true);
        assert_eq!((on.focused, on.partner), (Some(TabId(2)), Some(TabId(3))));
        assert_eq!(on.iter().collect::<Vec<_>>(), [TabId(2), TabId(3)]);
        assert!(on.contains(TabId(3)) && !on.contains(TabId(4)));
        assert_eq!(s.shown_pair(true), s.splits.first());
        // The flag off: the selected tab alone, and no pair shown.
        let off = s.on_screen(false);
        assert_eq!((off.focused, off.partner), (Some(TabId(2)), None));
        assert_eq!(s.shown_pair(false), None);
        // Another tab selected: it alone.
        s.selected = Some(TabId(4));
        assert_eq!(s.on_screen(true).partner, None);
        assert_eq!(s.shown_pair(true), None);
        s.selected = None;
        assert_eq!(s.on_screen(true), OnScreen::default());
        assert_eq!(OnScreen::default().iter().count(), 0);
    }

    #[test]
    fn swap_separate_and_resize() {
        let mut s = strip_of(4, 2);
        assert!(!s.swap_pair(TabId(2)) && !s.separate(TabId(2)) && !s.resize_pair(TabId(2), 300));
        assert!(s.make_pair(TabId(2), TabId(3), PAIR_EVEN));
        assert!(s.resize_pair(TabId(3), 300));
        assert_eq!(s.splits[0].permille, 300);
        assert!(s.resize_pair(TabId(2), 10));
        assert_eq!(s.splits[0].permille, PAIR_MIN);
        assert!(s.resize_pair(TabId(2), 300));
        // Swap: the pages change places in the strip and on screen; the share is mirrored.
        assert!(s.swap_pair(TabId(2)));
        assert_eq!(ids(&s), [1, 3, 2, 4]);
        assert_eq!(s.splits, [TabPair::new(TabId(3), TabId(2), 700)]);
        assert!(s.separate(TabId(2)));
        assert!(s.splits.is_empty());
        assert!(!s.separate(TabId(3)));
    }

    #[test]
    fn a_pair_that_stops_holding_is_dropped() {
        let pair = |s: &mut Strip| {
            s.splits.clear();
            assert!(s.make_pair(TabId(2), TabId(3), PAIR_EVEN));
        };
        let mut s = strip_of(5, 2);
        pair(&mut s);
        assert!(!s.pairs_hold(), "nothing to drop");
        // Closed.
        s.close(TabId(3));
        assert!(s.pairs_hold());
        assert!(s.splits.is_empty());
        // Pinned (the pin goes to the front).
        let mut s = strip_of(5, 2);
        pair(&mut s);
        s.pin(TabId(3));
        assert!(s.pairs_hold() && s.splits.is_empty());
        // A page that became an internal page.
        let mut s = strip_of(5, 2);
        pair(&mut s);
        s.tabs[1].url = Some(url("emblem://history"));
        assert!(s.pairs_hold() && s.splits.is_empty());
        // A tab put between the pages.
        let mut s = strip_of(5, 2);
        pair(&mut s);
        s.move_to(TabId(5), 2);
        assert_eq!(ids(&s), [1, 2, 5, 3, 4]);
        assert!(s.pairs_hold() && s.splits.is_empty());
        // Taken to another space.
        let mut s = strip_of(5, 2);
        pair(&mut s);
        s.take(TabId(2));
        assert!(s.pairs_hold() && s.splits.is_empty());
        // Two pairs that share a page (only a hand-made strip has them): the first stays.
        let mut s = strip_of(5, 2);
        s.splits = vec![
            TabPair::new(TabId(2), TabId(3), 400),
            TabPair::new(TabId(3), TabId(4), 500),
        ];
        assert!(s.pairs_hold());
        assert_eq!(s.splits, [TabPair::new(TabId(2), TabId(3), 400)]);
    }

    #[test]
    fn a_new_tab_goes_after_the_pair_on_screen() {
        let mut s = strip_of(4, 2);
        assert!(s.make_pair(TabId(2), TabId(3), PAIR_EVEN));
        assert!(s.insert_after_on_screen(tab(9, Life::Record, 0), true));
        assert_eq!(ids(&s), [1, 2, 3, 9, 4]);
        // From the right page too.
        s.selected = Some(TabId(3));
        assert!(s.insert_after_on_screen(tab(8, Life::Record, 0), true));
        assert_eq!(ids(&s), [1, 2, 3, 8, 9, 4]);
        assert!(!s.pairs_hold(), "the pair still holds");
        // With the flag off it is the selected tab's neighbour, and the pair is broken.
        s.selected = Some(TabId(2));
        assert!(s.insert_after_on_screen(tab(7, Life::Record, 0), false));
        assert_eq!(ids(&s), [1, 2, 7, 3, 8, 9, 4]);
        assert!(s.pairs_hold() && s.splits.is_empty());
    }

    #[test]
    fn a_tab_opened_from_a_page_goes_beside_it_or_after_its_pair() {
        let mut s = strip_of(4, 1);
        assert!(s.insert_after(tab(9, Life::Record, 0), TabId(3)));
        assert_eq!(ids(&s), [1, 2, 3, 9, 4]);
        // From either page of a pair: after both.
        let mut s = strip_of(4, 1);
        assert!(s.make_pair(TabId(2), TabId(3), PAIR_EVEN));
        assert!(s.insert_after(tab(9, Life::Record, 0), TabId(2)));
        assert!(s.insert_after(tab(8, Life::Record, 0), TabId(3)));
        assert_eq!(ids(&s), [1, 2, 3, 8, 9, 4]);
        assert!(!s.pairs_hold(), "the pair still holds");
        assert_eq!(s.selected, Some(TabId(1)));
    }

    #[test]
    fn a_pair_moves_as_one_and_nothing_lands_between_its_pages() {
        let mut s = strip_of(6, 2);
        assert!(s.make_pair(TabId(2), TabId(3), PAIR_EVEN));
        // The left page dragged to the end: both go, in order.
        s.move_keeping_pairs(TabId(2), 99);
        assert_eq!(ids(&s), [1, 4, 5, 6, 2, 3]);
        // The right page named: it ends at `to`, its partner right before it.
        s.move_keeping_pairs(TabId(3), 1);
        assert_eq!(ids(&s), [2, 3, 1, 4, 5, 6]);
        // Dragged down onto the row at index 2 (tab 1): the pair takes its place, tab 1 moves up.
        s.move_keeping_pairs(TabId(2), 2);
        assert_eq!(ids(&s), [1, 2, 3, 4, 5, 6]);
        s.move_keeping_pairs(TabId(2), 3);
        assert_eq!(ids(&s), [1, 4, 2, 3, 5, 6]);
        // A plain tab dropped between the pages goes after the pair.
        s.move_keeping_pairs(TabId(6), 3);
        assert_eq!(ids(&s), [1, 4, 2, 3, 6, 5]);
        s.move_keeping_pairs(TabId(1), 2);
        assert_eq!(ids(&s), [4, 2, 3, 1, 6, 5]);
        assert!(!s.pairs_hold());
        // Pins stay first: the pair stops behind them.
        s.pin(TabId(5));
        s.move_keeping_pairs(TabId(2), 0);
        assert_eq!(ids(&s), [5, 2, 3, 4, 1, 6]);
        // A pair dropped inside another pair: the other pair is put back together before it.
        assert!(s.make_pair(TabId(4), TabId(1), PAIR_EVEN));
        s.move_keeping_pairs(TabId(2), 3);
        assert_eq!(ids(&s), [5, 4, 1, 2, 3, 6]);
        assert!(!s.pairs_hold(), "both pairs hold");
        assert_eq!(s.splits.len(), 2);
    }
}
