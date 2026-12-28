//! Page zoom: how much each page is magnified, and what is remembered of it.
//!
//! A level is a whole number of thousandths (`1000` is 100 %), so the state stays `Eq` and no float
//! is kept: `⌘+` makes it a tenth bigger (`× 1.1`, as Search does), `⌘-` a tenth smaller, `⌘0`
//! puts it back, always inside `MIN`..=`MAX` (30 % to 500 %).
//!
//! **What is remembered.** A level is per tab (what its view shows) and, for a normal tab, per site
//! (the host of the page it is on): a view that is made, and a page that commits on another site,
//! get that site's level, so a site you zoomed stays zoomed in every tab and every page of it. **A
//! private tab remembers no site** (as Search keeps none), nor does a bench tab: its level is the
//! tab's own, goes with the tab, and no host of private browsing is left behind (R4).
//!
//! **What is written.** The sites' levels, one row per site in the profile's own file (#9): the
//! store's `zoom` table, `encode_row` and `read_row`. A tab's level is this run's only. A site back at
//! 100 % has no level here and no row there. At most `MAX_SITES` sites are remembered: one more
//! takes the place of the site zoomed longest ago (`to_make_room`).

use std::collections::BTreeMap;

use emblem_primitives::{Millis, TabId};
use serde::{Deserialize, Serialize};

/// 100 %: no zoom, what every site starts at.
pub const DEFAULT: u16 = 1000;
/// The smallest level: 30 %.
pub const MIN: u16 = 300;
/// The biggest level: 500 %.
pub const MAX: u16 = 5000;
/// The most sites whose level is remembered at once. Settings lists them all, so it is a number a
/// page can draw.
pub const MAX_SITES: usize = 500;
/// The largest stored row of a site (`encode_row` makes about 40 bytes). A bigger one is not read.
pub const MAX_ROW_BYTES: usize = 1024;
/// The longest host, in bytes (DNS).
const MAX_HOST_BYTES: usize = 253;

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

/// The level of one site, and when it was last set (which site gives way when there are too many).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SiteLevel {
    /// Thousandths: 1000 is 100 %.
    pub permille: u16,
    /// A row without it counts as the oldest.
    #[serde(default = "long_ago")]
    pub at: Millis,
}

fn long_ago() -> Millis {
    Millis(0)
}

/// Can a level be remembered for `host`? A host as an address has it: lower case, no port (an IPv6
/// one in its brackets). What is not one is never a key of the list, in memory or on disk.
pub fn valid_host(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= MAX_HOST_BYTES
        && host.bytes().all(|b| {
            b.is_ascii_lowercase()
                || b.is_ascii_digit()
                || matches!(b, b'.' | b'-' | b'_' | b':' | b'[' | b']')
        })
}

/// The stored row of a site at `level`: JSON.
pub fn encode_row(level: SiteLevel) -> Result<Vec<u8>, serde_json::Error> {
    serde_json::to_vec(&level)
}

/// The level in the stored row of `host`, or `None` for a row that is of no use: its key is not a
/// host, it is over `MAX_ROW_BYTES` or not the right JSON, or it says 100 %, which is no level. One
/// outside `MIN`..=`MAX` is pulled in.
pub fn read_row(host: &str, bytes: &[u8]) -> Option<SiteLevel> {
    if !valid_host(host) || bytes.len() > MAX_ROW_BYTES {
        return None;
    }
    let row: SiteLevel = serde_json::from_slice(bytes).ok()?;
    let permille = row.permille.clamp(MIN, MAX);
    (permille != DEFAULT).then_some(SiteLevel { permille, ..row })
}

/// `permille` as the person reads it, to the nearest whole percent: `91%` for 909.
pub fn percent_text(permille: u16) -> String {
    format!("{}%", permille.saturating_add(5) / 10)
}

/// What is zoomed. See the module docs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Zoom {
    /// The level of each site, set from normal tabs only; a site at `DEFAULT` is not here.
    sites: BTreeMap<String, SiteLevel>,
    /// The level each tab's page was last given, for a tab not at `DEFAULT`.
    tabs: BTreeMap<TabId, u16>,
}

impl Zoom {
    /// The levels the store read back, with no tab zoomed yet. Past `MAX_SITES` the sites zoomed
    /// longest ago are left out; they are the second value, for the store to delete.
    pub fn from_rows(rows: impl IntoIterator<Item = (String, SiteLevel)>) -> (Zoom, Vec<String>) {
        let mut zoom = Zoom {
            sites: rows.into_iter().collect(),
            tabs: BTreeMap::new(),
        };
        let mut by_age: Vec<(Millis, String)> = zoom
            .sites
            .iter()
            .map(|(host, level)| (level.at, host.clone()))
            .collect();
        by_age.sort();
        let over = by_age.len().saturating_sub(MAX_SITES);
        let dropped: Vec<String> = by_age.into_iter().take(over).map(|(_, h)| h).collect();
        for host in &dropped {
            zoom.sites.remove(host);
        }
        (zoom, dropped)
    }

    /// The level the page of `tab` is at, as far as the engine knows.
    pub fn of_tab(&self, tab: TabId) -> u16 {
        self.tabs.get(&tab).copied().unwrap_or(DEFAULT)
    }

    /// The level of the site `host`.
    pub fn of_site(&self, host: &str) -> u16 {
        self.sites.get(host).map_or(DEFAULT, |l| l.permille)
    }

    /// What is remembered of the site `host`, if anything is.
    pub fn site(&self, host: &str) -> Option<SiteLevel> {
        self.sites.get(host).copied()
    }

    /// Every site that is remembered, with its level, by name.
    pub fn sites(&self) -> impl Iterator<Item = (&str, SiteLevel)> {
        self.sites.iter().map(|(host, l)| (host.as_str(), *l))
    }

    /// The site that gives way when `host` is to be remembered: the one zoomed longest ago, when
    /// the list is full, `host` is not in it, and it can be (`valid_host`).
    pub fn to_make_room(&self, host: &str) -> Option<&str> {
        let known = self.sites.contains_key(host);
        if self.sites.len() < MAX_SITES || known || !valid_host(host) {
            return None;
        }
        self.sites
            .iter()
            .min_by_key(|(_, level)| level.at)
            .map(|(host, _)| host.as_str())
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

    /// The site `host` is at `level` from now on, set at `at`; `DEFAULT` forgets it. The list stays
    /// within `MAX_SITES` whoever calls (`to_make_room`), and a `host` that is none is not kept.
    pub(crate) fn set_site(&mut self, host: &str, level: u16, at: Millis) {
        let permille = level.clamp(MIN, MAX);
        if permille == DEFAULT {
            self.sites.remove(host);
        } else if valid_host(host) {
            if let Some(oldest) = self.to_make_room(host).map(str::to_owned) {
                self.sites.remove(&oldest);
            }
            self.sites
                .insert(host.to_owned(), SiteLevel { permille, at });
        }
    }

    /// The site `host` is not remembered any more.
    pub(crate) fn forget_site(&mut self, host: &str) {
        self.sites.remove(host);
    }

    /// No site is remembered any more.
    pub(crate) fn forget_sites(&mut self) {
        self.sites.clear();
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
        zoom.set_site("a.example", 1210, Millis(1));
        assert_eq!(zoom.of_tab(TabId(1)), 1210);
        assert_eq!(zoom.of_site("a.example"), 1210);
        assert_eq!((zoom.tab_count(), zoom.site_count()), (1, 1));
        zoom.set_tab(TabId(1), DEFAULT);
        zoom.set_site("a.example", DEFAULT, Millis(2));
        assert_eq!(zoom, Zoom::default());
        assert_eq!(zoom.of_tab(TabId(9)), DEFAULT);
        assert_eq!(zoom.of_site("nowhere.example"), DEFAULT);
    }

    fn name(n: usize) -> String {
        format!("site-{n}.example")
    }

    fn at(n: usize) -> Millis {
        Millis(u64::try_from(n).unwrap())
    }

    #[test]
    fn a_site_too_many_takes_the_place_of_the_one_zoomed_longest_ago() {
        let mut zoom = Zoom::default();
        for n in 0..MAX_SITES {
            assert_eq!(zoom.to_make_room(&name(n)), None);
            zoom.set_site(&name(n), 1100, at(n + 1));
        }
        // Site 0 is zoomed again, so site 1 is the one zoomed longest ago; a known site needs no
        // room.
        assert_eq!(zoom.to_make_room(&name(0)), None);
        zoom.set_site(&name(0), 1210, at(MAX_SITES + 1));
        assert_eq!(zoom.to_make_room("new.example"), Some(&*name(1)));
        assert_eq!(zoom.to_make_room("no host"), None);
        zoom.set_site("new.example", 1331, at(MAX_SITES + 2));
        assert_eq!(zoom.site_count(), MAX_SITES);
        assert_eq!(zoom.of_site(&name(1)), DEFAULT);
        assert_eq!(zoom.of_site(&name(0)), 1210);
        assert_eq!(zoom.of_site("new.example"), 1331);
        // Back at 100 % a site leaves room.
        zoom.set_site(&name(0), DEFAULT, at(MAX_SITES + 3));
        assert_eq!(zoom.site_count(), MAX_SITES - 1);
        assert_eq!(zoom.to_make_room("another.example"), None);
    }

    #[test]
    fn rows_read_back_are_the_sites_and_the_oldest_past_the_cap_are_named() {
        let rows = (0..MAX_SITES + 3).map(|n| {
            let level = SiteLevel {
                permille: 1100,
                // The higher the number, the longer ago.
                at: at(MAX_SITES + 3 - n),
            };
            (name(n), level)
        });
        let (zoom, dropped) = Zoom::from_rows(rows);
        assert_eq!(zoom.site_count(), MAX_SITES);
        assert_eq!(
            dropped,
            [name(MAX_SITES + 2), name(MAX_SITES + 1), name(MAX_SITES)]
        );
        assert_eq!(zoom.of_site(&name(0)), 1100);
        assert_eq!(zoom.tab_count(), 0);
    }

    #[test]
    fn a_row_is_read_as_it_was_written_and_a_useless_one_is_none() {
        let level = SiteLevel {
            permille: 1331,
            at: Millis(7),
        };
        let row = encode_row(level).unwrap();
        assert_eq!(read_row("a.example", &row), Some(level));
        // A field a later Emblem adds is no reason to lose the level, nor is a missing time.
        assert_eq!(
            read_row("a.example", br#"{"permille":1331,"at":7,"later":[1]}"#),
            Some(level)
        );
        let old = read_row("a.example", br#"{"permille":909}"#).unwrap();
        assert_eq!((old.permille, old.at), (909, Millis(0)));
        // Outside the range: pulled in.
        let most = read_row("a.example", br#"{"permille":60000,"at":1}"#).unwrap();
        assert_eq!(most.permille, MAX);
        for useless in [
            &br#"{"permille":1000,"at":1}"#[..],
            br#"{"permille":-1}"#,
            br#"{"permille":99999999}"#,
            br#"{"at":1}"#,
            b"1331",
            b"",
        ] {
            assert_eq!(read_row("a.example", useless), None, "{useless:?}");
        }
        let mut long = row.clone();
        long.resize(MAX_ROW_BYTES + 1, b' ');
        assert_eq!(read_row("a.example", &long), None);
        assert_eq!(read_row("Not A Host", &row), None);
    }

    #[test]
    fn only_a_host_is_remembered() {
        for good in ["a.example", "localhost", "127.0.0.1", "[::1]", "xn--p1ai"] {
            assert!(valid_host(good), "{good}");
        }
        let long = "a".repeat(254);
        let mut zoom = Zoom::default();
        for bad in ["", "A.example", "a b", "a/b", "a@b", "é.example", &long] {
            assert!(!valid_host(bad), "{bad}");
            zoom.set_site(bad, 1100, Millis(1));
        }
        assert_eq!(zoom, Zoom::default());
    }

    #[test]
    fn a_level_reads_as_whole_percent() {
        for (permille, text) in [(909, "91%"), (1100, "110%"), (1464, "146%"), (MAX, "500%")] {
            assert_eq!(percent_text(permille), text);
        }
    }

    #[test]
    fn a_site_and_all_sites_can_be_forgotten_and_the_tabs_keep_theirs() {
        let mut zoom = Zoom::default();
        zoom.set_tab(TabId(1), 1100);
        for host in ["a.example", "b.example", "c.example"] {
            zoom.set_site(host, 1100, Millis(1));
        }
        zoom.forget_site("b.example");
        let left: Vec<&str> = zoom.sites().map(|(host, _)| host).collect();
        assert_eq!(left, ["a.example", "c.example"]);
        zoom.forget_sites();
        assert_eq!((zoom.site_count(), zoom.tab_count()), (0, 1));
    }

    #[test]
    fn a_level_outside_the_range_is_pulled_in() {
        let mut zoom = Zoom::default();
        zoom.set_tab(TabId(1), u16::MAX);
        zoom.set_site("a.example", 0, Millis(1));
        assert_eq!(zoom.of_tab(TabId(1)), MAX);
        assert_eq!(zoom.of_site("a.example"), MIN);
    }

    #[test]
    fn a_closed_tab_is_forgotten() {
        let mut zoom = Zoom::default();
        zoom.set_tab(TabId(3), 1100);
        zoom.forget_tab(TabId(3));
        assert_eq!(zoom.tab_count(), 0);
    }
}
