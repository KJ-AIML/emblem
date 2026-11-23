//! `History`: the pages the person visited, one entry per page, kept in memory by the state and
//! written by the store (Task 10).
//!
//! What it never holds:
//! - a private or a bench tab's visits (`BrowserState::apply` records a `Visited` only when its
//!   `Persistence` is `Always`, R4);
//! - credentials: `record` and `key` use the URL as `SiteUrl::display_without_credentials` shows
//!   it, so `https://user:pass@host/` is stored as `https://host/`;
//! - a fragment: `https://a.com/x#top` and `https://a.com/x` are the same page;
//! - an `about:` page (`about:blank` would sit at the top of every list).
//!
//! The history holds at most `HISTORY_CAP` pages. When a new page does not fit, the entry with
//! the lowest `frecency` goes (never the page that was just recorded).
//!
//! The person can take pages out: `remove` (one page) and `clear_since` (every page last visited
//! at or after a time: the last hour, the last day, or everything, `since` 0). A page keeps only
//! its count and its last visit, so a page visited before and after `since` goes whole.

use std::collections::BTreeMap;

use emblem_primitives::{Millis, SiteUrl};
use serde::{Deserialize, Serialize};

/// The most pages the history keeps. Search keeps 2_000; ours is higher because the store
/// (redb) makes more cheap [plan call].
pub const HISTORY_CAP: usize = 10_000;

/// The most pages the history page lists at once (`address::search`'s cap).
pub const SEARCH_CAP: usize = 200;

/// A visit loses half its weight every 7 days.
pub const HALF_LIFE_MS: u64 = 7 * 24 * 60 * 60 * 1000;

/// A page whose key is longer than this is not recorded. The URL is the page's to choose, and
/// 10_000 of them must fit the memory budget (R1).
const MAX_KEY_BYTES: usize = 2048;

/// Titles are clipped to this many characters, for the same reason.
const MAX_TITLE_CHARS: usize = 300;

/// One page in the history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// The page, without credentials and without a fragment.
    pub url: SiteUrl,
    /// The title the page had on its last visit that had one.
    pub title: String,
    /// How many times the page was visited.
    pub count: u32,
    /// When it was last visited.
    pub last: Millis,
}

impl Entry {
    /// How much this page counts at `now`: `ln(count + 1)`, times 0.5 for every 7 days since the
    /// last visit (`recency_decay`). A `now` before `last` counts as no time passed.
    pub fn frecency(&self, now: Millis) -> f64 {
        let age = now.0.saturating_sub(self.last.0);
        // `f64::from(u32)` is exact, and `+ 1.0` cannot overflow where `count + 1` could.
        (f64::from(self.count) + 1.0).ln() * recency_decay(age)
    }
}

/// The pages visited, by `History::key`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct History {
    pub entries: BTreeMap<String, Entry>,
}

impl History {
    /// The identity of a page: its URL without credentials and without the fragment. The scheme
    /// stays (`http` and `https` are two pages) and so does the query (`/search?q=a` and
    /// `/search?q=b` are two pages).
    pub fn key(url: &SiteUrl) -> String {
        let mut key = url.display_without_credentials();
        if let Some(hash) = key.find('#') {
            key.truncate(hash);
        }
        key
    }

    /// Notes a visit to `url` at `at`: a new page starts at count 1; a known page counts one
    /// more, takes `at` as its last visit if it is later than the one it has (`last` never moves
    /// backwards) and takes `title` unless that is blank.
    ///
    /// Nothing is recorded for an `about:` page, for a key over 2048 bytes, or for a URL that
    /// cannot be written without its credentials. Titles are clipped to 300 characters. Over
    /// `HISTORY_CAP` pages, the page with the lowest `frecency` at `at` is dropped.
    pub fn record(&mut self, url: &SiteUrl, title: &str, at: Millis) {
        let key = Self::key(url);
        if key.len() > MAX_KEY_BYTES || key.starts_with("about:") {
            return;
        }
        // The key is the URL as it is stored: no credentials, no fragment. Reading it back
        // cannot fail (it is a URL that parsed, minus pieces), but if it ever did, nothing is
        // stored rather than the URL as it came.
        let Ok(page) = SiteUrl::parse(&key) else {
            return;
        };
        let title = clip_title(title);
        match self.entries.get_mut(&key) {
            Some(entry) => {
                entry.count = entry.count.saturating_add(1);
                // Never backwards: a visit stamped earlier still counts, the latest stays.
                entry.last = entry.last.max(at);
                if !title.is_empty() {
                    entry.title = title;
                }
            }
            None => {
                let entry = Entry {
                    url: page,
                    title,
                    count: 1,
                    last: at,
                };
                self.entries.insert(key.clone(), entry);
                if self.entries.len() > HISTORY_CAP {
                    self.drop_lowest(&key, at);
                }
            }
        }
    }

    /// Gives the page `url` is on the title `title`, if the history has the page. `count` and
    /// `last` stay as they are: a title is not a visit. A blank title is ignored (it would only
    /// erase one), the title is clipped like `record`'s, and a page that is not in the history is
    /// not added (only a visit adds one).
    pub fn retitle(&mut self, url: &SiteUrl, title: &str) {
        let title = clip_title(title);
        if title.is_empty() {
            return;
        }
        if let Some(entry) = self.entries.get_mut(&Self::key(url)) {
            entry.title = title;
        }
    }

    /// Drops the entry with the lowest `frecency` at `now`, except the page `keep`. Among equal
    /// scores the older visit goes, then the smaller key, so the choice is the same every time.
    fn drop_lowest(&mut self, keep: &str, now: Millis) {
        let lowest = self
            .entries
            .iter()
            .filter(|(key, _)| key.as_str() != keep)
            .map(|(key, entry)| (entry.frecency(now), entry.last, key))
            .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(b.2)))
            .map(|(_, _, key)| key.clone());
        if let Some(key) = lowest {
            self.entries.remove(&key);
        }
    }

    /// Forgets the page whose `key` is `key` (`History::key`). Was it there?
    pub fn remove(&mut self, key: &str) -> bool {
        self.entries.remove(key).is_some()
    }

    /// Forgets every page last visited at or after `since` (`Millis(0)`: all of them). How many
    /// went?
    pub fn clear_since(&mut self, since: Millis) -> usize {
        let before = self.entries.len();
        self.entries.retain(|_, entry| entry.last < since);
        before - self.entries.len()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The entry for the page `url` is on.
    pub fn get(&self, url: &SiteUrl) -> Option<&Entry> {
        self.entries.get(&Self::key(url))
    }

    /// The `n` pages visited last, newest first (History > Recently Visited, P3e): one row per
    /// page (the history keeps one entry per page), equal last visits in key order so the list is
    /// the same every time. Fewer when the history has fewer. The history never holds a private or
    /// a bench tab's visit (module docs), so neither does this (R4).
    pub fn recent(&self, n: usize) -> Vec<&Entry> {
        let mut newest: Vec<(&String, &Entry)> = self.entries.iter().collect();
        // The key order of the map is kept among equal visits (a stable sort).
        newest.sort_by_key(|(_, e)| std::cmp::Reverse(e.last));
        newest.into_iter().take(n).map(|(_, e)| e).collect()
    }
}

/// A day, in milliseconds.
pub const DAY_MS: u64 = 24 * 60 * 60 * 1000;

/// The number of the day `at` falls in, for a person whose clock is `tz_offset_min` minutes
/// ahead of UTC (negative: behind): whole days since 1970-01-01 on that clock. The domain has no
/// time zone; the window says what its own offset is.
pub fn day_of(at: Millis, tz_offset_min: i32) -> i64 {
    let offset_ms = i64::from(tz_offset_min) * 60_000;
    let day_ms = i64::try_from(DAY_MS).unwrap_or(i64::MAX);
    let at = i64::try_from(at.0).unwrap_or(i64::MAX);
    at.saturating_add(offset_ms).div_euclid(day_ms)
}

/// `0.5 ^ (age / 7 days)`: 1 for a visit just now, one half after 7 days, one quarter after 14.
pub(crate) fn recency_decay(age_ms: u64) -> f64 {
    (-(ms_to_f64(age_ms) / ms_to_f64(HALF_LIFE_MS))).exp2()
}

/// `ms` as a float, without `as` (denied): the high and the low 32 bits are each exact in an
/// `f64`, and the sum is rounded once.
fn ms_to_f64(ms: u64) -> f64 {
    const TWO_POW_32: f64 = 4_294_967_296.0;
    // A u64 shifted right by 32 and a u64 masked to 32 bits both fit a u32: `unwrap_or` is the
    // total way to say so.
    let high = u32::try_from(ms >> 32).unwrap_or(u32::MAX);
    let low = u32::try_from(ms & 0xFFFF_FFFF).unwrap_or(u32::MAX);
    f64::from(high) * TWO_POW_32 + f64::from(low)
}

/// The title, trimmed and clipped to `MAX_TITLE_CHARS` characters.
fn clip_title(title: &str) -> String {
    let title = title.trim();
    match title.char_indices().nth(MAX_TITLE_CHARS) {
        Some((end, _)) => title.get(..end).unwrap_or(title).to_owned(),
        None => title.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(s: &str) -> SiteUrl {
        SiteUrl::parse(s).unwrap()
    }

    fn at(ms: usize) -> Millis {
        Millis(u64::try_from(ms).unwrap())
    }

    #[test]
    fn recent_lists_distinct_pages_newest_first() {
        let mut h = History::default();
        h.record(&url("https://a.com/"), "A", Millis(10));
        h.record(&url("https://b.com/"), "B", Millis(30));
        h.record(&url("https://c.com/"), "C", Millis(20));
        // A second visit to a: one row, at its last visit; the fragment is the same page.
        h.record(&url("https://a.com/#top"), "", Millis(40));
        fn titles(h: &History, n: usize) -> Vec<String> {
            h.recent(n).iter().map(|e| e.title.clone()).collect()
        }
        assert_eq!(titles(&h, 10), ["A", "B", "C"]);
        assert_eq!(titles(&h, 2), ["A", "B"]);
        assert!(titles(&h, 0).is_empty());
        assert_eq!(h.recent(3)[0].count, 2);
        // Equal visits: key order.
        h.record(&url("https://e.com/"), "E", Millis(50));
        h.record(&url("https://d.com/"), "D", Millis(50));
        assert_eq!(titles(&h, 3), ["D", "E", "A"]);
        assert!(History::default().recent(8).is_empty());
    }

    #[test]
    fn retitle_changes_the_title_of_a_known_page_only() {
        let mut h = History::default();
        h.record(&url("https://a.com/x"), "", Millis(5));
        h.record(&url("https://a.com/x"), "", Millis(9));
        h.retitle(&url("https://a.com/x#frag"), "  Page X  ");
        let e = h.get(&url("https://a.com/x")).unwrap();
        // The title is trimmed; the count and the last visit are what the visits made them.
        assert_eq!(
            (e.title.as_str(), e.count, e.last),
            ("Page X", 2, Millis(9))
        );
        // A blank title erases nothing.
        h.retitle(&url("https://a.com/x"), " \t");
        assert_eq!(h.get(&url("https://a.com/x")).unwrap().title, "Page X");
        // A page with no entry does not get one: only a visit adds a page.
        h.retitle(&url("https://a.com/other"), "Other");
        assert_eq!(h.len(), 1);
        // The clip of `record` applies.
        h.retitle(&url("https://a.com/x"), &"é".repeat(400));
        assert_eq!(
            h.get(&url("https://a.com/x"))
                .unwrap()
                .title
                .chars()
                .count(),
            MAX_TITLE_CHARS
        );
    }

    #[test]
    fn remove_and_clear_since_take_whole_pages() {
        let mut h = History::default();
        h.record(&url("https://a.com/"), "A", Millis(10));
        h.record(&url("https://b.com/"), "B", Millis(20));
        h.record(&url("https://c.com/"), "C", Millis(30));
        // A page visited before `since` and again after it goes whole: the entry keeps a count
        // and a last visit, not each visit.
        h.record(&url("https://a.com/"), "A", Millis(40));
        assert!(h.remove("https://b.com/"));
        assert!(!h.remove("https://b.com/"));
        assert_eq!(h.clear_since(Millis(30)), 2);
        assert_eq!(h.entries.keys().collect::<Vec<_>>(), Vec::<&String>::new());
        h.record(&url("https://d.com/"), "D", Millis(5));
        assert_eq!(h.clear_since(Millis(6)), 0);
        assert_eq!(h.clear_since(Millis(0)), 1);
        assert!(h.is_empty());
    }

    #[test]
    fn day_of_counts_days_on_the_persons_clock() {
        let day = DAY_MS;
        assert_eq!(day_of(Millis(0), 0), 0);
        assert_eq!(day_of(Millis(day - 1), 0), 0);
        assert_eq!(day_of(Millis(day), 0), 1);
        // An hour ahead of UTC: the last hour of day 0 is already day 1.
        assert_eq!(day_of(Millis(day - 3_600_000), 60), 1);
        assert_eq!(day_of(Millis(day - 3_600_001), 60), 0);
        // Behind UTC (or before the epoch on the person's clock): floor, not truncation.
        assert_eq!(day_of(Millis(3_600_000), -120), -1);
        assert_eq!(
            day_of(Millis(u64::MAX), 840),
            i64::MAX / i64::try_from(DAY_MS).unwrap()
        );
    }

    #[test]
    fn history_key_drops_fragment() {
        assert_eq!(History::key(&url("https://a.com/x#top")), "https://a.com/x");
        assert_eq!(
            History::key(&url("https://a.com/x#top")),
            History::key(&url("https://a.com/x"))
        );
        assert_eq!(History::key(&url("https://a.com/#")), "https://a.com/");
        assert_eq!(
            History::key(&url("https://a.com/x?q=1#a#b")),
            "https://a.com/x?q=1"
        );
    }

    #[test]
    fn history_key_keeps_scheme_and_query() {
        assert_ne!(
            History::key(&url("http://a.com/")),
            History::key(&url("https://a.com/"))
        );
        assert_ne!(
            History::key(&url("https://a.com/s?q=a")),
            History::key(&url("https://a.com/s?q=b"))
        );
        assert_eq!(
            History::key(&url("https://a.com/s?q=a&r=b#frag")),
            "https://a.com/s?q=a&r=b"
        );
    }

    #[test]
    fn history_caps_10000() {
        let mut h = History::default();
        for i in 0..HISTORY_CAP {
            h.record(&url(&format!("https://site{i}.test/")), "t", at(i));
        }
        assert_eq!(h.len(), HISTORY_CAP);
        // One more page: the entry with the lowest score goes, and the new page stays.
        h.record(&url("https://new.test/"), "t", at(HISTORY_CAP));
        assert_eq!(h.len(), HISTORY_CAP);
        assert!(h.get(&url("https://new.test/")).is_some());
        // Same count, so the oldest visit has the lowest score.
        assert!(h.get(&url("https://site0.test/")).is_none());
        assert!(h.get(&url("https://site1.test/")).is_some());
    }

    #[test]
    fn history_cap_drops_by_score_not_by_age_alone() {
        let mut h = History::default();
        // Page 0 is the oldest but was visited many times.
        for _ in 0..50 {
            h.record(&url("https://site0.test/"), "t", Millis(0));
        }
        for i in 1..HISTORY_CAP {
            h.record(&url(&format!("https://site{i}.test/")), "t", at(i));
        }
        assert_eq!(h.len(), HISTORY_CAP);
        h.record(&url("https://new.test/"), "t", at(HISTORY_CAP));
        assert_eq!(h.len(), HISTORY_CAP);
        assert!(h.get(&url("https://site0.test/")).is_some());
        assert!(h.get(&url("https://site1.test/")).is_none());
    }

    #[test]
    fn history_never_drops_the_page_just_recorded() {
        let mut h = History::default();
        for i in 0..HISTORY_CAP {
            // Every page is a favourite.
            for _ in 0..3 {
                h.record(
                    &url(&format!("https://fav{i}.test/")),
                    "t",
                    Millis(1_000_000),
                );
            }
        }
        h.record(&url("https://once.test/"), "t", Millis(0));
        assert_eq!(h.len(), HISTORY_CAP);
        assert!(h.get(&url("https://once.test/")).is_some());
    }

    #[test]
    fn history_never_stores_credentials() {
        let mut h = History::default();
        let with = url("https://user:s3cret@example.com/x?q=1#top");
        h.record(&with, "Example", Millis(1));
        assert_eq!(h.len(), 1);
        let (key, entry) = h.entries.iter().next().unwrap();
        assert_eq!(key, "https://example.com/x?q=1");
        assert_eq!(entry.url.as_str(), "https://example.com/x?q=1");
        // The same page with and without credentials is one entry.
        h.record(&url("https://example.com/x?q=1"), "Example", Millis(2));
        assert_eq!(h.len(), 1);
        assert_eq!(h.get(&with).unwrap().count, 2);
        // Nowhere in the serialised form, nor in the debug form.
        for text in [serde_json::to_string(&h).unwrap(), format!("{h:?}")] {
            assert!(!text.contains("s3cret"), "{text}");
            assert!(!text.contains("user"), "{text}");
        }
        // A username alone is credentials too.
        let mut h2 = History::default();
        h2.record(&url("http://admin@intranet.test/"), "", Millis(1));
        assert!(!serde_json::to_string(&h2).unwrap().contains("admin"));
    }

    #[test]
    fn record_counts_visits_and_keeps_the_last_title() {
        let mut h = History::default();
        let u = url("https://a.com/x");
        h.record(&u, "First", Millis(10));
        let e = h.get(&u).unwrap();
        assert_eq!(
            (e.count, e.last, e.title.as_str()),
            (1, Millis(10), "First")
        );

        // The fragment does not make a second page; the title and time move on.
        h.record(&url("https://a.com/x#part"), "Second", Millis(20));
        assert_eq!(h.len(), 1);
        let e = h.get(&u).unwrap();
        assert_eq!(
            (e.count, e.last, e.title.as_str()),
            (2, Millis(20), "Second")
        );
        assert_eq!(e.url.as_str(), "https://a.com/x");

        // A blank title keeps the one we had.
        h.record(&u, "  ", Millis(30));
        h.record(&u, "", Millis(40));
        let e = h.get(&u).unwrap();
        assert_eq!(
            (e.count, e.last, e.title.as_str()),
            (4, Millis(40), "Second")
        );
    }

    /// Task 17: a visit stamped before the last one (a clock that stepped back, events applied out
    /// of order) still counts, but `last` never moves backwards: it keeps `max(last, at)`.
    #[test]
    fn record_keeps_the_latest_last_visit() {
        let mut h = History::default();
        let u = url("https://a.com/x");
        h.record(&u, "First", Millis(50));
        h.record(&u, "Earlier", Millis(20));
        let e = h.get(&u).unwrap();
        assert_eq!((e.count, e.last), (2, Millis(50)));
        h.record(&u, "", Millis(70));
        assert_eq!(h.get(&u).unwrap().last, Millis(70));
    }

    #[test]
    fn record_saturates_the_count() {
        let mut h = History::default();
        let u = url("https://a.com/");
        h.record(&u, "t", Millis(1));
        if let Some(e) = h.entries.get_mut(&History::key(&u)) {
            e.count = u32::MAX;
        }
        h.record(&u, "t", Millis(2));
        assert_eq!(h.get(&u).unwrap().count, u32::MAX);
    }

    #[test]
    fn record_skips_about_pages_and_huge_urls() {
        let mut h = History::default();
        h.record(&url("about:blank"), "", Millis(1));
        assert!(h.is_empty());
        let long = format!("https://a.com/{}", "x".repeat(MAX_KEY_BYTES));
        h.record(&url(&long), "t", Millis(1));
        assert!(h.is_empty());
        let fits = format!("https://a.com/{}", "x".repeat(MAX_KEY_BYTES - 14));
        h.record(&url(&fits), "t", Millis(1));
        assert_eq!(h.len(), 1);
        // File pages are recorded.
        h.record(&url("file:///tmp/x.html"), "x", Millis(2));
        assert_eq!(h.len(), 2);
    }

    #[test]
    fn record_clips_a_long_title() {
        let mut h = History::default();
        let u = url("https://a.com/");
        h.record(&u, &"é".repeat(MAX_TITLE_CHARS + 50), Millis(1));
        assert_eq!(h.get(&u).unwrap().title.chars().count(), MAX_TITLE_CHARS);
        // Exactly at the limit is kept whole.
        h.record(&u, &"y".repeat(MAX_TITLE_CHARS), Millis(2));
        assert_eq!(h.get(&u).unwrap().title.len(), MAX_TITLE_CHARS);
    }

    #[test]
    fn the_half_life_is_seven_days_in_milliseconds() {
        assert_eq!(HALF_LIFE_MS, 604_800_000);
        assert_eq!(HISTORY_CAP, 10_000);
    }

    #[test]
    fn decay_halves_every_seven_days() {
        assert!((recency_decay(0) - 1.0).abs() < 1e-12);
        assert!((recency_decay(HALF_LIFE_MS) - 0.5).abs() < 1e-12);
        assert!((recency_decay(2 * HALF_LIFE_MS) - 0.25).abs() < 1e-12);
        // Whole seven days is not a special case: half a half-life is 1/sqrt(2).
        assert!((recency_decay(HALF_LIFE_MS / 2) - 0.5_f64.sqrt()).abs() < 1e-9);
        // Very old and very large ages are finite and never negative.
        for age in [u64::MAX, u64::MAX / 2, 1 << 53, (1 << 53) + 1] {
            let d = recency_decay(age);
            assert!(d.is_finite() && d >= 0.0, "{age}: {d}");
        }
        assert!(recency_decay(1) > recency_decay(2));
    }

    #[test]
    fn frecency_grows_with_count_and_shrinks_with_age() {
        let e = |count, last| Entry {
            url: url("https://a.com/"),
            title: String::new(),
            count,
            last: Millis(last),
        };
        let now = Millis(10 * HALF_LIFE_MS);
        let fresh = |count| e(count, 10 * HALF_LIFE_MS).frecency(now);
        assert!((fresh(1) - 2.0_f64.ln()).abs() < 1e-12);
        assert!((fresh(2) - 3.0_f64.ln()).abs() < 1e-12);
        assert!(fresh(10) > fresh(2));
        let week_old = e(1, 9 * HALF_LIFE_MS).frecency(now);
        assert!((week_old - fresh(1) / 2.0).abs() < 1e-12);
        // A last visit after `now` (a clock that went back) counts as now.
        assert!((e(1, 11 * HALF_LIFE_MS).frecency(now) - fresh(1)).abs() < 1e-12);
        // The count at the top of its range does not overflow.
        assert!(e(u32::MAX, 0).frecency(Millis(0)).is_finite());
    }

    #[test]
    fn history_round_trips_through_json() {
        let mut h = History::default();
        h.record(&url("https://a.com/x?q=1"), "A", Millis(5));
        h.record(&url("file:///tmp/x.html"), "", Millis(6));
        let json = serde_json::to_string(&h).unwrap();
        let back: History = serde_json::from_str(&json).unwrap();
        assert_eq!(back, h);
    }
}
