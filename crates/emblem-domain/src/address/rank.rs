//! `rank`: the suggestions under the address field for what has been typed so far.
//!
//! Where they come from: the pages in the history, the tabs that are open (passed in by the
//! caller, which decides which tabs may be shown), and one "search for what you typed" line.
//!
//! The score of a page is `fuzzy score x ln(count + 1) x recency decay` (`Entry::frecency`): how
//! well the typed text matches, how often the page was visited, and how recently (the weight
//! halves every 7 days). The fuzzy score is the better of the page's URL (without scheme and
//! `www.`, credentials already gone) and its title, with the title counting three quarters. An
//! open tab scores its fuzzy score times 2, as if it had been visited about 7 times just now,
//! and hides the history entry for the same page so it is offered once, as "switch to tab".
//!
//! The result has at most 8 suggestions: up to 7 pages and tabs, best first, then the search line
//! (always last, so it is always there to pick). A blank query has no suggestions. Ties break the
//! same way every time (tabs first, then the more recent visit, then the URL), so the list does not
//! flicker.
//!
//! Inline completion: the first suggestion carries `inline: true` only when it is a page and what
//! was typed is a prefix of its host and path, ignoring ASCII case and the page's leading `www.`
//! (typing `git` completes `github.com/`, and `www.git` completes `www.github.com/` for a page that
//! has the `www.`). The URL's query string and the scheme are not part of it: typing `hub`, a
//! fuzzy match in the middle of the host, never completes. `inline_completion` gives the text the
//! field should append.
//!
//! `search` is the history page's use of the same scorer: every page that matches (a blank query
//! matches all), the best `cap` of them by the same score, listed newest visit first.

use std::cmp::Ordering;

use emblem_primitives::{Millis, SiteUrl, TabId};

use super::fuzzy;
use crate::history::{Entry, History};

/// The most suggestions `rank` returns.
pub const MAX_SUGGESTIONS: usize = 8;

/// An open tab counts as if it had been visited about 7 times just now (`ln 8` is 2.08).
const OPEN_TAB_WEIGHT: f64 = 2.0;

/// A title match counts three quarters of a URL match: the URL is what the person types.
const TITLE_WEIGHT_NUM: u32 = 3;
const TITLE_WEIGHT_DEN: u32 = 4;

/// One line under the address field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Suggestion {
    /// A page from the history. `inline` is true on the first suggestion only, and only when the
    /// typed text is a prefix of the page's host and path (see the module docs).
    Url {
        url: SiteUrl,
        title: String,
        inline: bool,
    },
    /// A tab that is already open: switch to it.
    OpenTab { id: TabId, title: String },
    /// Search for this text.
    Search { query: String },
}

/// Suggestions for `query`, best first, at most `MAX_SUGGESTIONS`.
///
/// `open` is the tabs to offer as `(id, title, url)`; the url is whatever text the tab shows
/// (it is parsed to tell which history entry it duplicates, and matched without its credentials).
/// `now` is the time the recency decay counts from.
pub fn rank(
    query: &str,
    history: &History,
    open: &[(TabId, &str, &str)],
    now: Millis,
) -> Vec<Suggestion> {
    let typed = query;
    let query = query.trim();
    if query.is_empty() {
        return Vec::new();
    }
    // What is matched is the query without a typed scheme and `www.`, as the pages are.
    let needle = without_www(without_scheme(query)).as_bytes();
    if needle.is_empty() {
        // Only "https://" or "www." so far: nothing to look for yet.
        return vec![Suggestion::Search {
            query: query.to_owned(),
        }];
    }
    let room = MAX_SUGGESTIONS - 1;
    let mut best: Vec<Hit<'_>> = Vec::with_capacity(room + 1);

    // The tabs first: the pages they show must not be offered a second time. The list of those
    // pages is short (one per matching tab) and sorted for `binary_search`.
    let mut shown: Vec<String> = Vec::new();
    for (index, (_, title, tab_url)) in open.iter().enumerate() {
        let key = SiteUrl::parse(tab_url).map(|u| History::key(&u));
        let text = key.as_deref().map_or(*tab_url, bare);
        if let Some(fuzzy) = page_score(needle, text, title) {
            offer(
                &mut best,
                Hit {
                    score: f64::from(fuzzy) * OPEN_TAB_WEIGHT,
                    what: What::Tab(index),
                },
                room,
            );
            shown.extend(key);
        }
    }
    shown.sort_unstable();

    for (key, entry) in &history.entries {
        let Some(fuzzy) = page_score(needle, bare(key), &entry.title) else {
            continue;
        };
        let score = f64::from(fuzzy) * entry.frecency(now);
        if best.len() == room && best.last().is_some_and(|worst| score < worst.score) {
            continue;
        }
        if shown.binary_search_by(|k| k.as_str().cmp(key)).is_ok() {
            continue;
        }
        offer(
            &mut best,
            Hit {
                score,
                what: What::Page(key, entry),
            },
            room,
        );
    }

    let mut out = Vec::with_capacity(best.len() + 1);
    for (place, hit) in best.iter().enumerate() {
        out.push(match hit.what {
            What::Tab(index) => match open.get(index) {
                Some((id, title, _)) => Suggestion::OpenTab {
                    id: *id,
                    title: (*title).to_owned(),
                },
                None => continue,
            },
            What::Page(key, entry) => Suggestion::Url {
                url: entry.url.clone(),
                title: entry.title.clone(),
                // Only the first suggestion can complete, and it is compared with the text as
                // typed, blanks included.
                inline: place == 0 && completion_in(typed, host_and_path(key)).is_some(),
            },
        });
    }
    out.push(Suggestion::Search {
        query: query.to_owned(),
    });
    out
}

/// What `search` found: how many pages matched, and the best of them.
#[derive(Debug, Clone, PartialEq)]
pub struct Search<'a> {
    /// How many pages matched in all (`pages` has at most `cap` of them).
    pub matched: usize,
    /// The pages kept, the most recent visit first (ties by key), as `(key, entry)`.
    pub pages: Vec<(&'a str, &'a Entry)>,
}

/// The pages of `history` that match `query` (what the address field's `rank` matches on: the
/// page's address without its scheme and `www.`, or its title, a letter wrong forgiven). A blank
/// query, or one that is only a scheme or `www.`, matches every page. When more than `cap`
/// match, the `cap` with the best score are kept (`fuzzy score x frecency`, as `rank` scores
/// them; a blank query has no fuzzy score, so the newest are kept). The kept pages come back
/// newest visit first.
pub fn search<'a>(query: &str, history: &'a History, now: Millis, cap: usize) -> Search<'a> {
    let needle = without_www(without_scheme(query.trim())).as_bytes();
    let mut hits: Vec<(f64, &str, &Entry)> = Vec::new();
    for (key, entry) in &history.entries {
        let fuzzy = if needle.is_empty() {
            Some(1)
        } else {
            page_score(needle, bare(key), &entry.title)
        };
        if let Some(fuzzy) = fuzzy {
            let score = if needle.is_empty() {
                0.0
            } else {
                f64::from(fuzzy) * entry.frecency(now)
            };
            hits.push((score, key.as_str(), entry));
        }
    }
    let matched = hits.len();
    // Best first: higher score, then the more recent visit, then the smaller key.
    hits.sort_by(|a, b| {
        b.0.total_cmp(&a.0)
            .then_with(|| b.2.last.cmp(&a.2.last))
            .then_with(|| a.1.cmp(b.1))
    });
    hits.truncate(cap);
    // Shown newest first.
    hits.sort_by(|a, b| b.2.last.cmp(&a.2.last).then_with(|| a.1.cmp(b.1)));
    Search {
        matched,
        pages: hits
            .into_iter()
            .map(|(_, key, entry)| (key, entry))
            .collect(),
    }
}

/// One candidate with its score.
struct Hit<'a> {
    score: f64,
    what: What<'a>,
}

enum What<'a> {
    /// The index into `open`.
    Tab(usize),
    /// A history entry and its key.
    Page(&'a str, &'a Entry),
}

/// Best first: higher score, then a tab before a page, then (tabs) the earlier one in `open`,
/// (pages) the more recent visit and then the smaller key.
fn order(a: &Hit<'_>, b: &Hit<'_>) -> Ordering {
    b.score
        .total_cmp(&a.score)
        .then_with(|| match (&a.what, &b.what) {
            (What::Tab(x), What::Tab(y)) => x.cmp(y),
            (What::Tab(_), What::Page(..)) => Ordering::Less,
            (What::Page(..), What::Tab(_)) => Ordering::Greater,
            (What::Page(ka, ea), What::Page(kb, eb)) => {
                eb.last.cmp(&ea.last).then_with(|| ka.cmp(kb))
            }
        })
}

/// Puts `hit` in `best` (sorted, best first) if it is among the best `room`.
fn offer<'a>(best: &mut Vec<Hit<'a>>, hit: Hit<'a>, room: usize) {
    let place = best.partition_point(|kept| order(kept, &hit) != Ordering::Greater);
    if place < room {
        best.insert(place, hit);
        best.truncate(room);
    }
}

/// The better of the URL's score and the title's three quarters.
fn page_score(needle: &[u8], bare_url: &str, title: &str) -> Option<u32> {
    let by_url = fuzzy::score(needle, bare_url.as_bytes());
    let by_title = fuzzy::score(needle, title.as_bytes())
        .map(|s| (s / TITLE_WEIGHT_DEN * TITLE_WEIGHT_NUM).max(1));
    by_url.max(by_title)
}

/// `key` after `http://` or `https://` (any URL after its `://`, `about:` pages as they are).
fn after_scheme(key: &str) -> &str {
    key.split_once("://").map_or(key, |(_, rest)| rest)
}

fn without_scheme(text: &str) -> &str {
    for scheme in ["https://", "http://"] {
        if let Some(head) = text.get(..scheme.len())
            && head.eq_ignore_ascii_case(scheme)
        {
            return text.get(scheme.len()..).unwrap_or(text);
        }
    }
    text
}

fn without_www(text: &str) -> &str {
    match text.get(..4) {
        Some(head) if head.eq_ignore_ascii_case("www.") => text.get(4..).unwrap_or(text),
        _ => text,
    }
}

/// What a page is matched on: the key without scheme and without a leading `www.`.
fn bare(key: &str) -> &str {
    without_www(after_scheme(key))
}

/// The host and path of a key: after the scheme, before the query string.
fn host_and_path(key: &str) -> &str {
    let rest = after_scheme(key);
    rest.split('?').next().unwrap_or(rest)
}

/// The part of `host_and_path` that follows `typed`, when `typed` is a prefix of it, with or
/// without the page's leading `www.`. The `www.`-less form is tried first.
fn completion_in<'a>(typed: &str, host_and_path: &'a str) -> Option<&'a str> {
    if typed.is_empty() {
        return None;
    }
    [without_www(host_and_path), host_and_path]
        .into_iter()
        .find_map(|candidate| {
            let head = candidate.get(..typed.len())?;
            let rest = candidate.get(typed.len()..)?;
            (head.eq_ignore_ascii_case(typed) && !rest.is_empty()).then_some(rest)
        })
}

/// The text to append to `typed` so the field reads as `url`'s host and path, when `typed` is a
/// prefix of them (the rule in the module docs); `None` when it is not, or when there is nothing
/// left to append. `typed` is the field's text as it is, untrimmed.
pub fn inline_completion(typed: &str, url: &SiteUrl) -> Option<String> {
    let key = History::key(url);
    completion_in(typed, host_and_path(&key)).map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::{Entry, HALF_LIFE_MS};

    const DAY: u64 = 24 * 60 * 60 * 1000;
    const NOW: Millis = Millis(100 * DAY);

    fn url(s: &str) -> SiteUrl {
        SiteUrl::parse(s).unwrap()
    }

    fn visit(h: &mut History, u: &str, title: &str, count: u32, last: Millis) {
        let u = url(u);
        let entry = Entry {
            url: u.clone(),
            title: title.to_owned(),
            count,
            last,
        };
        h.entries.insert(History::key(&u), entry);
    }

    fn urls(s: &[Suggestion]) -> Vec<&str> {
        s.iter()
            .map(|s| match s {
                Suggestion::Url { url, .. } => url.as_str(),
                Suggestion::OpenTab { title, .. } => title.as_str(),
                Suggestion::Search { query } => query.as_str(),
            })
            .collect()
    }

    fn first_is_inline(s: &[Suggestion]) -> bool {
        matches!(s.first(), Some(Suggestion::Url { inline: true, .. }))
    }

    #[test]
    fn search_matches_with_the_fuzzy_scorer_and_lists_newest_first() {
        let mut h = History::default();
        visit(
            &mut h,
            "https://github.com/rust",
            "Rust on GitHub",
            3,
            Millis(5 * DAY),
        );
        visit(
            &mut h,
            "https://news.example/",
            "Daily news",
            1,
            Millis(9 * DAY),
        );
        visit(
            &mut h,
            "https://shop.example/gethub",
            "Not it",
            1,
            Millis(7 * DAY),
        );
        // A blank query lists every page, the newest first (ties by key).
        let all = search("", &h, NOW, 10);
        assert_eq!(all.matched, 3);
        let keys: Vec<&str> = all.pages.iter().map(|(k, _)| *k).collect();
        assert_eq!(
            keys,
            [
                "https://news.example/",
                "https://shop.example/gethub",
                "https://github.com/rust"
            ]
        );
        // The scorer of the address field: a subsequence of the address or the title, a wrong
        // letter forgiven, a typed scheme and `www.` ignored.
        let hits = |q: &str| -> Vec<&str> {
            search(q, &h, NOW, 10)
                .pages
                .iter()
                .map(|(k, _)| *k)
                .collect()
        };
        assert_eq!(
            hits("github"),
            ["https://shop.example/gethub", "https://github.com/rust"]
        );
        assert_eq!(hits("https://www.news"), ["https://news.example/"]);
        assert_eq!(hits("daily"), ["https://news.example/"]);
        assert_eq!(hits("zzzzqq"), Vec::<&str>::new());
        // Only a scheme: nothing to look for, so everything.
        assert_eq!(search("https://", &h, NOW, 10).matched, 3);
    }

    #[test]
    fn search_keeps_the_best_matches_when_there_are_more_than_the_cap() {
        let mut h = History::default();
        // Ten pages match; the three that match best (visited often and just now) are shown, in
        // the order of their last visit.
        for i in 0..10_u64 {
            let count = if i == 2 || i == 5 || i == 7 { 50 } else { 1 };
            visit(
                &mut h,
                &format!("https://exa-{i}.test/"),
                "",
                count,
                Millis(NOW.0 - (10 - i) * 1000),
            );
        }
        let found = search("exa-", &h, NOW, 3);
        assert_eq!(found.matched, 10);
        let keys: Vec<&str> = found.pages.iter().map(|(k, _)| *k).collect();
        assert_eq!(
            keys,
            [
                "https://exa-7.test/",
                "https://exa-5.test/",
                "https://exa-2.test/"
            ]
        );
        // A blank query keeps the newest.
        let newest = search("", &h, NOW, 3);
        let keys: Vec<&str> = newest.pages.iter().map(|(k, _)| *k).collect();
        assert_eq!(
            keys,
            [
                "https://exa-9.test/",
                "https://exa-8.test/",
                "https://exa-7.test/"
            ]
        );
    }

    #[test]
    fn rank_prefers_frequent_recent() {
        let mut h = History::default();
        let days_ago = |d: u64| Millis(NOW.0 - d * DAY);
        // The same match in four pages that differ only in how often and when.
        visit(&mut h, "https://exa-once-new.test/", "", 1, NOW);
        visit(&mut h, "https://exa-once-old.test/", "", 1, days_ago(28));
        visit(&mut h, "https://exa-often-new.test/", "", 30, days_ago(1));
        visit(&mut h, "https://exa-often-old.test/", "", 30, days_ago(60));
        let got = rank("exa-", &h, &[], NOW);
        assert_eq!(
            urls(&got),
            [
                "https://exa-often-new.test/",
                "https://exa-once-new.test/",
                // One visit 28 days ago: 0.69 * 2^-4 = 0.043. 30 visits 60 days ago:
                // 3.43 * 2^-8.6 = 0.009.
                "https://exa-once-old.test/",
                "https://exa-often-old.test/",
                "exa-",
            ]
        );
    }

    #[test]
    fn rank_weighs_recency_by_a_seven_day_half_life() {
        let mut h = History::default();
        let weeks_ago = |w: u64| Millis(NOW.0 - w * HALF_LIFE_MS);
        // Scores: 5 visits a week ago ln 6 / 2 = 0.90; 1 visit now ln 2 = 0.69; 2 visits a week
        // ago ln 3 / 2 = 0.55; 5 visits two weeks ago ln 6 / 4 = 0.45.
        visit(&mut h, "https://exa-a.test/", "", 5, weeks_ago(1));
        visit(&mut h, "https://exa-b.test/", "", 1, NOW);
        visit(&mut h, "https://exa-c.test/", "", 2, weeks_ago(1));
        visit(&mut h, "https://exa-d.test/", "", 5, weeks_ago(2));
        let got = rank("exa-", &h, &[], NOW);
        assert_eq!(
            urls(&got),
            [
                "https://exa-a.test/",
                "https://exa-b.test/",
                "https://exa-c.test/",
                "https://exa-d.test/",
                "exa-",
            ]
        );
    }

    #[test]
    fn rank_caps_at_8() {
        let mut h = History::default();
        for i in 0..50 {
            visit(&mut h, &format!("https://site{i:02}.test/"), "", 1 + i, NOW);
        }
        let got = rank("site", &h, &[], NOW);
        assert_eq!(got.len(), MAX_SUGGESTIONS);
        // Seven pages, best first (the most visited), and the search line last.
        assert!(matches!(got.last(), Some(Suggestion::Search { query }) if query == "site"));
        assert_eq!(urls(&got)[0], "https://site49.test/");
        assert_eq!(urls(&got)[6], "https://site43.test/");
        // Open tabs count toward the cap too.
        let titles: Vec<String> = (0..20).map(|i| format!("tab site {i}")).collect();
        let open: Vec<(TabId, &str, &str)> = titles
            .iter()
            .enumerate()
            .map(|(i, t)| {
                (
                    TabId(u64::try_from(i).unwrap() + 1),
                    t.as_str(),
                    "https://x.test/",
                )
            })
            .collect();
        assert_eq!(rank("site", &h, &open, NOW).len(), MAX_SUGGESTIONS);
    }

    #[test]
    fn rank_has_the_search_line_even_with_nothing_found() {
        let h = History::default();
        let got = rank("  rust book ", &h, &[], NOW);
        assert_eq!(
            got,
            [Suggestion::Search {
                query: "rust book".to_owned()
            }]
        );
    }

    #[test]
    fn rank_blank_query_has_no_suggestions() {
        let mut h = History::default();
        visit(&mut h, "https://a.test/", "A", 5, NOW);
        for q in ["", "  ", "\t"] {
            assert_eq!(rank(q, &h, &[], NOW), []);
        }
        // Only a scheme or a `www.` is nothing to look for either.
        for q in ["https://", "www.", "http://www."] {
            let got = rank(q, &h, &[], NOW);
            assert!(
                matches!(got.as_slice(), [Suggestion::Search { .. }]),
                "{q}: {got:?}"
            );
        }
    }

    #[test]
    fn inline_only_on_prefix() {
        let mut h = History::default();
        visit(
            &mut h,
            "https://www.github.com/rust-lang/rust",
            "Rust",
            3,
            NOW,
        );
        // `www.` is skipped: `git` completes github.com.
        assert!(first_is_inline(&rank("git", &h, &[], NOW)));
        assert!(first_is_inline(&rank("GIT", &h, &[], NOW)));
        assert!(first_is_inline(&rank("github.com/ru", &h, &[], NOW)));
        // A page with the `www.` also completes from a query that starts with it.
        assert!(first_is_inline(&rank("www.git", &h, &[], NOW)));
        // A match in the middle, a typo, a scheme, the title, the query string: not a prefix.
        for q in [
            "hub",
            "gtihub",
            "ithub",
            "https://git",
            "rust-lang",
            "gihub",
            "github.com/rust-lang/rustx",
        ] {
            let got = rank(q, &h, &[], NOW);
            assert!(
                matches!(got.first(), Some(Suggestion::Url { inline: false, .. })),
                "{q}: {got:?}"
            );
        }
        // Everything typed already: nothing to append.
        assert!(!first_is_inline(&rank(
            "github.com/rust-lang/rust",
            &h,
            &[],
            NOW
        )));
    }

    #[test]
    fn inline_ignores_the_query_string_and_the_title() {
        let mut h = History::default();
        visit(&mut h, "https://a.test/search?q=zebra", "zebra", 3, NOW);
        assert!(first_is_inline(&rank("a.te", &h, &[], NOW)));
        assert!(!first_is_inline(&rank("a.test/search?q", &h, &[], NOW)));
        assert!(!first_is_inline(&rank("zeb", &h, &[], NOW)));
    }

    #[test]
    fn only_the_first_suggestion_is_inline() {
        let mut h = History::default();
        visit(&mut h, "https://github.com/", "", 9, NOW);
        visit(&mut h, "https://gitlab.com/", "", 3, NOW);
        let got = rank("git", &h, &[], NOW);
        assert_eq!(
            urls(&got),
            ["https://github.com/", "https://gitlab.com/", "git"]
        );
        let inline: Vec<bool> = got
            .iter()
            .filter_map(|s| match s {
                Suggestion::Url { inline, .. } => Some(*inline),
                _ => None,
            })
            .collect();
        assert_eq!(inline, [true, false]);
    }

    #[test]
    fn an_open_tab_first_is_never_inline() {
        let mut h = History::default();
        visit(&mut h, "https://github.com/", "", 1, NOW);
        let open = [(TabId(1), "GitHub", "https://github.com/pulls")];
        let got = rank("git", &h, &open, NOW);
        assert!(matches!(got.first(), Some(Suggestion::OpenTab { .. })));
        assert!(!first_is_inline(&got));
    }

    #[test]
    fn inline_completion_text() {
        let u = url("https://www.github.com/rust-lang?tab=1");
        assert_eq!(
            inline_completion("git", &u).as_deref(),
            Some("hub.com/rust-lang")
        );
        assert_eq!(
            inline_completion("Git", &u).as_deref(),
            Some("hub.com/rust-lang")
        );
        assert_eq!(
            inline_completion("www.gi", &u).as_deref(),
            Some("thub.com/rust-lang")
        );
        assert_eq!(inline_completion("github.com/rust-lang", &u), None);
        assert_eq!(inline_completion("", &u), None);
        assert_eq!(inline_completion(" git", &u), None);
        assert_eq!(inline_completion("git ", &u), None);
        assert_eq!(inline_completion("hub", &u), None);
        // A URL is ASCII (punycode, percent escapes); typed text that is not never splits it.
        let idn = url("https://bücher.de/");
        assert_eq!(
            inline_completion("xn--b", &idn).as_deref(),
            Some("cher-kva.de/")
        );
        assert_eq!(inline_completion("xn--bcher-kva.de/x", &idn), None);
        assert_eq!(inline_completion("bücher", &idn), None);
        assert_eq!(inline_completion("xn--bü", &idn), None);
        // Credentials are never part of it.
        let c = url("https://user:pw@example.com/");
        assert_eq!(inline_completion("us", &c), None);
        assert_eq!(inline_completion("exa", &c).as_deref(), Some("mple.com/"));
    }

    #[test]
    fn rank_forgives_a_typo_and_matches_titles() {
        let mut h = History::default();
        visit(&mut h, "https://github.com/", "GitHub", 2, NOW);
        visit(
            &mut h,
            "https://doc.rust-lang.org/book/",
            "The Rust Programming Language",
            2,
            NOW,
        );
        assert_eq!(
            urls(&rank("gtihub", &h, &[], NOW))[0],
            "https://github.com/"
        );
        assert_eq!(
            urls(&rank("programming lang", &h, &[], NOW))[0],
            "https://doc.rust-lang.org/book/"
        );
        assert_eq!(urls(&rank("zzzzz", &h, &[], NOW)), ["zzzzz"]);
    }

    #[test]
    fn rank_ignores_a_typed_scheme_and_www() {
        let mut h = History::default();
        visit(&mut h, "https://www.github.com/", "", 2, NOW);
        for q in [
            "https://github",
            "http://www.github.com",
            "www.github",
            "HTTPS://WWW.GIT",
        ] {
            let got = rank(q, &h, &[], NOW);
            assert_eq!(urls(&got)[0], "https://www.github.com/", "{q}");
        }
    }

    #[test]
    fn open_tabs_come_first_and_hide_their_history_entry() {
        let mut h = History::default();
        visit(&mut h, "https://github.com/", "GitHub", 5, NOW);
        visit(&mut h, "https://gitlab.com/", "GitLab", 5, NOW);
        let open = [
            (
                TabId(7),
                "GitHub: Let's build",
                "https://github.com/#readme",
            ),
            (TabId(8), "Docs", "https://docs.test/"),
        ];
        let got = rank("git", &h, &open, NOW);
        assert_eq!(
            got,
            [
                Suggestion::OpenTab {
                    id: TabId(7),
                    title: "GitHub: Let's build".to_owned()
                },
                Suggestion::Url {
                    url: url("https://gitlab.com/"),
                    title: "GitLab".to_owned(),
                    inline: false
                },
                Suggestion::Search {
                    query: "git".to_owned()
                },
            ]
        );
        // A tab that does not match is not offered, and the history is as it was.
        let none = [(TabId(8), "Docs", "https://docs.test/")];
        let got = rank("git", &h, &none, NOW);
        assert!(got.iter().all(|s| !matches!(s, Suggestion::OpenTab { .. })));
        assert_eq!(
            urls(&got),
            ["https://github.com/", "https://gitlab.com/", "git"]
        );
    }

    #[test]
    fn open_tabs_match_on_title_or_url_without_credentials() {
        let h = History::default();
        let open = [
            (TabId(1), "Rust Book", "https://doc.rust-lang.org/book/"),
            (TabId(2), "Other", "https://user:s3cret@internal.test/"),
        ];
        let by_title = rank("rust bo", &h, &open, NOW);
        assert!(matches!(
            by_title[0],
            Suggestion::OpenTab { id: TabId(1), .. }
        ));
        let by_url = rank("internal", &h, &open, NOW);
        assert!(matches!(
            by_url[0],
            Suggestion::OpenTab { id: TabId(2), .. }
        ));
        // The credentials are not text to match.
        let by_secret = rank("s3cret", &h, &open, NOW);
        assert_eq!(by_secret.len(), 1, "{by_secret:?}");
        let by_user = rank("user:s3", &h, &open, NOW);
        assert_eq!(by_user.len(), 1, "{by_user:?}");
    }

    #[test]
    fn ties_break_the_same_way_every_time() {
        let mut h = History::default();
        for name in ["c", "a", "b"] {
            visit(&mut h, &format!("https://{name}.tie.test/"), "", 1, NOW);
        }
        let got = rank("tie.test", &h, &[], NOW);
        assert_eq!(
            urls(&got),
            [
                "https://a.tie.test/",
                "https://b.tie.test/",
                "https://c.tie.test/",
                "tie.test"
            ]
        );
        // A later visit comes first.
        visit(&mut h, "https://c.tie.test/", "", 1, Millis(NOW.0 + 1));
        let got = rank("tie.test", &h, &[], Millis(NOW.0 + 1));
        assert_eq!(urls(&got)[0], "https://c.tie.test/");
    }

    #[test]
    fn order_breaks_a_tie_tab_first_then_recent_then_key() {
        let entry = |last| Entry {
            url: url("https://x.test/"),
            title: String::new(),
            count: 1,
            last: Millis(last),
        };
        let (old, new) = (entry(1), entry(2));
        let tab = |index| Hit {
            score: 1.0,
            what: What::Tab(index),
        };
        let page = |key, e| Hit {
            score: 1.0,
            what: What::Page(key, e),
        };
        // A higher score wins whatever the kind.
        let better = Hit {
            score: 1.5,
            what: What::Page("z", &old),
        };
        assert_eq!(order(&better, &tab(0)), Ordering::Less);
        assert_eq!(order(&tab(0), &better), Ordering::Greater);
        // On equal scores: a tab before a page, the earlier tab, the newer visit, the smaller key.
        assert_eq!(order(&tab(5), &page("a", &new)), Ordering::Less);
        assert_eq!(order(&page("a", &new), &tab(5)), Ordering::Greater);
        assert_eq!(order(&tab(1), &tab(2)), Ordering::Less);
        assert_eq!(order(&page("z", &new), &page("a", &old)), Ordering::Less);
        assert_eq!(order(&page("a", &old), &page("b", &old)), Ordering::Less);
        assert_eq!(order(&page("a", &old), &page("a", &old)), Ordering::Equal);
    }

    #[test]
    fn rank_never_surfaces_a_fragment_or_credentials() {
        let mut h = History::default();
        h.record(
            &url("https://user:s3cret@example.com/x#frag"),
            "Ex",
            Millis(5),
        );
        let got = rank("example", &h, &[], Millis(6));
        assert_eq!(urls(&got)[0], "https://example.com/x");
        for s in &got {
            assert!(!format!("{s:?}").contains("s3cret"));
        }
        assert!(rank("s3cret", &h, &[], Millis(6)).len() == 1);
    }
}
