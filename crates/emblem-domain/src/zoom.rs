//! Page zoom: how much each page is magnified, and what is remembered of it.
//!
//! A level is a whole number of thousandths (`1000` is 100 %), so the state stays `Eq` and no float
//! is kept: `⌘+` makes it a tenth bigger (`× 1.1`, as Search does), `⌘-` a tenth smaller, `⌘0`
//! puts it back, always inside `MIN`..=`MAX` (30 % to 500 %).
//!
//! **What is remembered.** A level is per tab (what its view shows) and per site (the host of the
//! page it is on): a page that commits on a site gets that site's level, so a site you zoomed stays
//! zoomed in every tab and every page of it. A private tab and a normal one have a site's level
//! each (`(private, host)`, as `BrowserState::cert_bypass` does), so what you do in a private tab
//! never changes a normal one and the reverse. **Runtime only: nothing here is written** (R4 holds
//! trivially, and a zoom is forgotten at quit; keeping it would be a new table, not done yet).
//! The sites map holds at most `MAX_SITES`; past that a new site's level lasts for the tab only.

use std::collections::BTreeMap;

use emblem_primitives::TabId;

/// 100 %: no zoom, what every site starts at.
pub const DEFAULT: u16 = 1000;
/// The smallest level: 30 %.
pub const MIN: u16 = 300;
/// The biggest level: 500 %.
pub const MAX: u16 = 5000;
/// The most sites whose level is remembered at once.
pub const MAX_SITES: usize = 1_000;

/// What a zoom key does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// `⌘+`: a tenth bigger.
    In,
    /// `⌘-`: a tenth smaller.
    Out,
    /// `⌘0`: actual size.
    Reset,
}

/// The level after `step` from `current`, rounded to a thousandth and kept within `MIN`..=`MAX`.
/// `Out` undoes `In` (a tenth up and a tenth down is where it began) wherever the limits allow, to the thousandth.
pub fn stepped(current: u16, step: Step) -> u16 {
    let level = u32::from(current.clamp(MIN, MAX));
    let next = match step {
        Step::In => (level * 11 + 5) / 10,
        Step::Out => (level * 10 + 5) / 11,
        Step::Reset => u32::from(DEFAULT),
    };
    u16::try_from(next).map_or(MAX, |n| n.clamp(MIN, MAX))
}

/// What is zoomed. See the module docs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Zoom {
    /// The level of each site, for private tabs (`true`) or the others; a site at `DEFAULT` is not
    /// here.
    sites: BTreeMap<(bool, String), u16>,
    /// The level each tab's page was last given, for a tab not at `DEFAULT`.
    tabs: BTreeMap<TabId, u16>,
}

impl Zoom {
    /// The level the page of `tab` is at, as far as the engine knows.
    pub fn of_tab(&self, tab: TabId) -> u16 {
        self.tabs.get(&tab).copied().unwrap_or(DEFAULT)
    }

    /// The level of the site `host` for private tabs (`private`) or the others.
    pub fn of_site(&self, private: bool, host: &str) -> u16 {
        self.sites
            .get(&(private, host.to_owned()))
            .copied()
            .unwrap_or(DEFAULT)
    }

    /// `tab`'s page is at `level` now.
    pub(crate) fn set_tab(&mut self, tab: TabId, level: u16) {
        let level = level.clamp(MIN, MAX);
        if level == DEFAULT {
            self.tabs.remove(&tab);
        } else {
            self.tabs.insert(tab, level);
        }
    }

    /// The site `host` is at `level` from now on; `DEFAULT` forgets it. A new site past
    /// `MAX_SITES` is not remembered.
    pub(crate) fn set_site(&mut self, private: bool, host: &str, level: u16) {
        let key = (private, host.to_owned());
        let level = level.clamp(MIN, MAX);
        if level == DEFAULT {
            self.sites.remove(&key);
        } else if self.sites.contains_key(&key) || self.sites.len() < MAX_SITES {
            self.sites.insert(key, level);
        }
    }

    /// `tab` is gone.
    pub(crate) fn forget_tab(&mut self, tab: TabId) {
        self.tabs.remove(&tab);
    }

    /// How many sites are remembered.
    pub fn site_count(&self) -> usize {
        self.sites.len()
    }

    /// How many tabs are off `DEFAULT`.
    pub fn tab_count(&self) -> usize {
        self.tabs.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_step_is_a_tenth_and_out_undoes_in() {
        assert_eq!(stepped(1000, Step::In), 1100);
        assert_eq!(stepped(1100, Step::In), 1210);
        assert_eq!(stepped(1210, Step::In), 1331);
        assert_eq!(stepped(1000, Step::Out), 909);
        // Out undoes In for every level on the way, and In undoes Out.
        let mut level = DEFAULT;
        for _ in 0..8 {
            let up = stepped(level, Step::In);
            assert_eq!(stepped(up, Step::Out), level, "{level}");
            level = up;
        }
        // Going down, whole thousandths cannot undo every step exactly: it is never more than one
        // thousandth (0.1 %) off.
        let mut level = DEFAULT;
        for _ in 0..8 {
            let down = stepped(level, Step::Out);
            assert!(stepped(down, Step::In).abs_diff(level) <= 1, "{level}");
            level = down;
        }
    }

    #[test]
    fn the_level_stays_between_thirty_and_five_hundred_percent() {
        let mut level = DEFAULT;
        for _ in 0..200 {
            level = stepped(level, Step::In);
        }
        assert_eq!(level, MAX);
        for _ in 0..200 {
            level = stepped(level, Step::Out);
        }
        assert_eq!(level, MIN);
        // A level outside the range (it never is) is pulled in first.
        assert_eq!(stepped(u16::MAX, Step::Out), (MAX * 10 + 5) / 11);
        assert_eq!(stepped(0, Step::In), (MIN * 11 + 5) / 10);
    }

    #[test]
    fn reset_is_actual_size_from_anywhere() {
        for level in [MIN, 909, DEFAULT, 1331, MAX] {
            assert_eq!(stepped(level, Step::Reset), DEFAULT);
        }
    }

    #[test]
    fn a_level_at_default_is_not_kept() {
        let mut zoom = Zoom::default();
        zoom.set_tab(TabId(1), 1210);
        zoom.set_site(false, "a.example", 1210);
        assert_eq!(zoom.of_tab(TabId(1)), 1210);
        assert_eq!(zoom.of_site(false, "a.example"), 1210);
        assert_eq!((zoom.tab_count(), zoom.site_count()), (1, 1));
        zoom.set_tab(TabId(1), DEFAULT);
        zoom.set_site(false, "a.example", DEFAULT);
        assert_eq!(zoom, Zoom::default());
        assert_eq!(zoom.of_tab(TabId(9)), DEFAULT);
        assert_eq!(zoom.of_site(true, "nowhere.example"), DEFAULT);
    }

    #[test]
    fn a_private_tab_and_a_normal_one_have_a_level_each_for_a_site() {
        let mut zoom = Zoom::default();
        zoom.set_site(true, "a.example", 1500);
        assert_eq!(zoom.of_site(true, "a.example"), 1500);
        assert_eq!(zoom.of_site(false, "a.example"), DEFAULT);
        zoom.set_site(false, "a.example", 700);
        assert_eq!(zoom.of_site(true, "a.example"), 1500);
        assert_eq!(zoom.of_site(false, "a.example"), 700);
    }

    #[test]
    fn at_most_a_thousand_sites_are_remembered_and_a_known_one_can_still_change() {
        let mut zoom = Zoom::default();
        for n in 0..MAX_SITES + 50 {
            zoom.set_site(false, &format!("site-{n}.example"), 1100);
        }
        assert_eq!(zoom.site_count(), MAX_SITES);
        assert_eq!(
            zoom.of_site(false, &format!("site-{}.example", MAX_SITES)),
            DEFAULT
        );
        zoom.set_site(false, "site-0.example", 1210);
        assert_eq!(zoom.of_site(false, "site-0.example"), 1210);
        zoom.set_site(false, "site-0.example", DEFAULT);
        assert_eq!(zoom.site_count(), MAX_SITES - 1);
    }

    #[test]
    fn a_level_outside_the_range_is_pulled_in() {
        let mut zoom = Zoom::default();
        zoom.set_tab(TabId(1), u16::MAX);
        zoom.set_site(false, "a.example", 0);
        assert_eq!(zoom.of_tab(TabId(1)), MAX);
        assert_eq!(zoom.of_site(false, "a.example"), MIN);
    }

    #[test]
    fn a_closed_tab_is_forgotten() {
        let mut zoom = Zoom::default();
        zoom.set_tab(TabId(3), 1100);
        zoom.forget_tab(TabId(3));
        assert_eq!(zoom.tab_count(), 0);
    }
}
