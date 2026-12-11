//! Split view (#28): two tabs of one strip shown side by side, a `TabPair`.
//!
//! The pair lives in its `Strip` (`Strip::splits`), so it parks with its space and will be per
//! window later (#29). The focused page is `strip.selected`; the partner is the other one.
//!
//! Task 0 skeleton: the types and the `impl Strip` answers that keep today's behaviour. No pair is
//! ever made yet (`make_pair` refuses), `pair_of` finds none, and `on_screen` is the selected tab
//! alone. Stream A fills the bodies in; the names and signatures stay.

use emblem_primitives::TabId;

use super::Strip;

/// The narrowest a page of a pair may be, in thousandths of the page area's width.
pub const PAIR_MIN: u16 = 200;
/// The widest a page of a pair may be, in thousandths of the page area's width.
pub const PAIR_MAX: u16 = 800;
/// An even split.
pub const PAIR_EVEN: u16 = 500;

/// Two tabs side by side. `left` is right before `right` in the strip while the pair holds
/// (`Strip::pairs_hold`). `permille` is the left page's share of the width, clamped to
/// `PAIR_MIN ..= PAIR_MAX`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TabPair {
    pub left: TabId,
    pub right: TabId,
    pub permille: u16,
}

impl TabPair {
    /// A pair of `left` and `right` with the left page's share clamped to the limits.
    pub fn new(left: TabId, right: TabId, permille: u16) -> TabPair {
        TabPair {
            left,
            right,
            permille: clamp_permille(permille),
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
    /// The pair `tab` is a page of, if any. Skeleton: none yet.
    pub fn pair_of(&self, _tab: TabId) -> Option<&TabPair> {
        None
    }

    /// The tabs on screen, with `split_on` the `split_view` flag. Skeleton: the selected tab
    /// alone, as today.
    pub fn on_screen(&self, _split_on: bool) -> OnScreen {
        OnScreen {
            focused: self.selected,
            partner: None,
        }
    }

    /// Pairs `left` and `right` at `permille`. Skeleton: refused (false), nothing changes.
    pub fn make_pair(&mut self, _left: TabId, _right: TabId, _permille: u16) -> bool {
        false
    }

    /// Drops the pair `tab` is in. Skeleton: there is none (false).
    pub fn separate(&mut self, _tab: TabId) -> bool {
        false
    }

    /// Swaps the two pages of the pair `tab` is in. Skeleton: there is none (false).
    pub fn swap_pair(&mut self, _tab: TabId) -> bool {
        false
    }

    /// Sets the left page's share of the pair `tab` is in. Skeleton: there is none (false).
    pub fn resize_pair(&mut self, _tab: TabId, _permille: u16) -> bool {
        false
    }

    /// Drops every pair that no longer holds (plan decision 3). Skeleton: nothing to drop.
    pub fn pairs_hold(&mut self) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tabs::Life;
    use crate::tabs::fixtures::{strip, tab};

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

    #[test]
    fn the_skeleton_keeps_todays_answers() {
        let mut s = strip(
            vec![tab(1, Life::Background, 1), tab(2, Life::Active, 2)],
            Some(2),
        );
        let before = s.clone();
        for split_on in [false, true] {
            let on = s.on_screen(split_on);
            assert_eq!(on.focused, Some(TabId(2)));
            assert_eq!(on.partner, None);
            assert!(on.contains(TabId(2)) && !on.contains(TabId(1)));
            assert_eq!(on.iter().collect::<Vec<_>>(), [TabId(2)]);
        }
        assert!(!s.make_pair(TabId(1), TabId(2), PAIR_EVEN));
        assert!(!s.separate(TabId(1)));
        assert!(!s.swap_pair(TabId(1)));
        assert!(!s.resize_pair(TabId(1), 300));
        s.pairs_hold();
        assert_eq!(s.pair_of(TabId(1)), None);
        assert_eq!(s, before);
        assert!(s.splits.is_empty());
        assert_eq!(OnScreen::default().iter().count(), 0);
    }
}
