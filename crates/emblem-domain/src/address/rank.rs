//! `rank`: the suggestions under the address field for what has been typed so far.
//!
//! Where they come from: the pages in the history, the person's bookmarks, the tabs that are open
//! (passed in by the caller, which decides which tabs may be shown), and one "search for what you
//! typed" line.
//!
//! The score of a page is `fuzzy score x ln(count + 1) x recency decay` (`Entry::frecency`): how
//! well the typed text matches, how often the page was visited, and how recently (the weight
//! halves every 7 days). The fuzzy score is the better of the page's URL (without scheme and
//! `www.`, credentials already gone) and its title, with the title counting three quarters. An
//! open tab scores its fuzzy score times 2, as if it had been visited about 7 times just now,
//! and, when it is shown, hides the history entry for the same page so it is offered once, as
//! "switch to tab" (a tab cut from the top seven hides nothing, so the page can still be offered
//! from the history or the bookmarks). A
//! bookmark scores its fuzzy score times 1.5 (as if the page had been visited about 3.5 times just
//! now: above a page seen once, below an open tab), and a page that is bookmarked and was visited
//! keeps the better of the two scores. It is offered once, as the bookmark, and hides the history
//! entry for the same page; an open tab hides the bookmark too. So a page that is in all three is
//! shown as the tab, then the bookmark, then the history entry. The same page in two folders is
//! one bookmark here (the first one made).
//!
//! The result has at most 8 suggestions: up to 7 pages and tabs, best first, then the search line
//! (always last, so it is always there to pick). A blank query has no suggestions. Ties break the
//! same way every time (tabs first, then the more recent visit, then the URL), so the list does not
//! flicker. Bookmarks are the person's own: a private tab makes no difference to them.
//!
//! **Return goes to the site** (`with_site_first`): when what is typed is the start of the host of a
//! site the person has visited or bookmarked (`gemini` for `gemini.google.com`), that site's home
//! page is put first with `inline: true`, and the field fills in the rest of the host
//! (`site_completion`) and chooses the line. The rules:
//!
//! - The host only, ignoring ASCII case and its leading `www.` (typing `www.git` completes
//!   `www.github.com`; `www.` alone completes nothing). A match in the middle (`hub`), in the title
//!   or in the path never completes, and neither does text with a blank or a `/` in it.
//! - The home page, never a deeper page that was visited.
//! - Of several sites, a host typed in full first, then the one visited the most and the latest
//!   (the sum of its pages' `Entry::frecency`; a bookmark counts `BOOKMARK_WEIGHT` once).
//! - Digits alone do not complete an IP address, and a host in Punycode is completed only for one
//!   who types `xn--`.
//!
//! `search` is the history page's use of the same scorer: every page that matches (a blank query
//! matches all), the best `cap` of them by the same score, listed newest visit first.

use std::cmp::Ordering;

use emblem_primitives::{Millis, SiteUrl, TabId};

use std::collections::{BTreeMap, HashSet};

use super::fuzzy;
use crate::bookmarks::BookmarkTree;
use crate::history::{Entry, History};

/// The most suggestions `rank` returns.
pub const MAX_SUGGESTIONS: usize = 8;

/// An open tab counts as if it had been visited about 7 times just now (`ln 8` is 2.08).
const OPEN_TAB_WEIGHT: f64 = 2.0;

/// A bookmark counts as if it had been visited about 3.5 times just now (`ln 4.5` is 1.5): above a
/// page seen once or twice, below an open tab (2.0).
const BOOKMARK_WEIGHT: f64 = 1.5;

/// A title match counts three quarters of a URL match: the URL is what the person types.
const TITLE_WEIGHT_NUM: u32 = 3;
const TITLE_WEIGHT_DEN: u32 = 4;

/// One line under the address field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Suggestion {
    /// A page from the history. `inline` is true only on the site `with_site_first` puts first:
    /// the field fills in the rest of its host (see the module docs).
    Url {
        url: SiteUrl,
        title: String,
        inline: bool,
    },
    /// A page the person bookmarked (its address as the bookmark keeps it, without credentials).
    Bookmark { url: SiteUrl, title: String },
    /// A tab that is already open: switch to it.
    OpenTab { id: TabId, title: String },
    /// Search for this text.
    Search { query: String },
}

/// Suggestions for `query`, best first, at most `MAX_SUGGESTIONS`.
///
/// `open` is the tabs to offer as `(id, title, url)`; the url is whatever text the tab shows
/// (it is parsed to tell which history entry it duplicates, and matched without its credentials).
/// `bookmarks` is the person's bookmarks, which the caller passes as they are (an empty tree
/// offers none). `now` is the time the recency decay counts from.
pub fn rank(
    query: &str,
    history: &History,
    open: &[(TabId, &str, &str)],
    bookmarks: &BookmarkTree,
    now: Millis,
) -> Vec<Suggestion> {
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
    // A tab hides its page's bookmark and history entry only if the tab is shown: one cut from
    // the top seven hides nothing. Which tabs are shown depends on what they hide, so the pick is
    // made again without the tabs that were cut until it settles. Each round can only cut more
    // tabs (what they stop hiding competes too), so it ends; nearly always after one round, or
    // two when a matching tab was cut.
    let mut hides = vec![true; open.len()];
    let best = loop {
        let (best, matched) = pick(needle, history, open, bookmarks, now, &hides);
        let mut cut = matched;
        for hit in &best {
            if let What::Tab(index) = hit.what
                && let Some(slot) = cut.get_mut(index)
            {
                *slot = false;
            }
        }
        // `cut`: the tabs that matched and are not shown. The pick stands when none of them hid.
        if !cut.iter().zip(&hides).any(|(cut, hid)| *cut && *hid) {
            break best;
        }
        for (hid, cut) in hides.iter_mut().zip(&cut) {
            *hid = *hid && !cut;
        }
    };

    let mut out = Vec::with_capacity(best.len() + 1);
    for hit in &best {
        out.push(match hit.what {
            What::Tab(index) => match open.get(index) {
                Some((id, title, _)) => Suggestion::OpenTab {
                    id: *id,
                    title: (*title).to_owned(),
                },
                None => continue,
            },
            What::Bookmark(title, url, _) => Suggestion::Bookmark {
                url: (*url).clone(),
                title: (*title).to_owned(),
            },
            What::Page(_, entry) => Suggestion::Url {
                url: entry.url.clone(),
                title: entry.title.clone(),
                inline: false,
            },
        });
    }
    out.push(Suggestion::Search {
        query: query.to_owned(),
    });
    out
}

/// The best `MAX_SUGGESTIONS - 1` candidates for `needle`, best first: the matching tabs, the
/// bookmarks and the history entries, a page offered once. A tab whose `hides` entry is true hides
/// the bookmark and the history entry of the page it shows. Also which tabs matched, by index.
fn pick<'a>(
    needle: &[u8],
    history: &'a History,
    open: &[(TabId, &str, &str)],
    bookmarks: &'a BookmarkTree,
    now: Millis,
    hides: &[bool],
) -> (Vec<Hit<'a>>, Vec<bool>) {
    let room = MAX_SUGGESTIONS - 1;
    let mut best: Vec<Hit<'a>> = Vec::with_capacity(room + 1);

    // The tabs first: the pages they show must not be offered a second time (those that `hides`
    // says may still hide). The list of those pages is short (one per matching tab) and sorted
    // for `binary_search`.
    let mut shown: Vec<String> = Vec::new();
    let mut matched = vec![false; open.len()];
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
            if let Some(slot) = matched.get_mut(index) {
                *slot = true;
            }
            if hides.get(index).copied().unwrap_or(true) {
                shown.extend(key);
            }
        }
    }
    shown.sort_unstable();

    // The bookmarks next: a page in a tab is not offered again, and one that was visited keeps the
    // better of its two scores. The pages offered are not offered a second time from the history.
    let mut marked: HashSet<String> = HashSet::new();
    for (_, title, url) in bookmarks.links() {
        let Some(fuzzy) = page_score(needle, bare(url.as_str()), title) else {
            continue;
        };
        let base = f64::from(fuzzy) * BOOKMARK_WEIGHT;
        // Not good enough to be shown, and not offered, so the history entry of the page (which
        // may score better) is still its own candidate below.
        if best.len() == room && best.last().is_some_and(|worst| base < worst.score) {
            continue;
        }
        let key = History::key(url);
        if shown.binary_search(&key).is_ok() || marked.contains(&key) {
            continue;
        }
        let visited = history.entries.get(&key).and_then(|entry| {
            page_score(needle, bare(&key), &entry.title)
                .map(|fuzzy| f64::from(fuzzy) * entry.frecency(now))
        });
        let score = visited.map_or(base, |v| base.max(v));
        marked.insert(key.clone());
        offer(
            &mut best,
            Hit {
                score,
                what: What::Bookmark(title, url, key),
            },
            room,
        );
    }

    for (key, entry) in &history.entries {
        let Some(fuzzy) = page_score(needle, bare(key), &entry.title) else {
            continue;
        };
        let score = f64::from(fuzzy) * entry.frecency(now);
        if best.len() == room && best.last().is_some_and(|worst| score < worst.score) {
            continue;
        }
        if shown.binary_search_by(|k| k.as_str().cmp(key)).is_ok() || marked.contains(key) {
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

    (best, matched)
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
    /// A bookmark: its title, its address, and its `History::key`.
    Bookmark(&'a str, &'a SiteUrl, String),
    /// A history entry and its key.
    Page(&'a str, &'a Entry),
}

/// Best first: higher score, then a tab before a bookmark before a page, then (tabs) the earlier one
/// in `open`, (bookmarks) the smaller key, (pages) the more recent visit and then the smaller key.
fn order(a: &Hit<'_>, b: &Hit<'_>) -> Ordering {
    /// A tab, a bookmark, a page.
    fn kind(what: &What<'_>) -> u8 {
        match what {
            What::Tab(_) => 0,
            What::Bookmark(..) => 1,
            What::Page(..) => 2,
        }
    }
    b.score
        .total_cmp(&a.score)
        .then_with(|| kind(&a.what).cmp(&kind(&b.what)))
        .then_with(|| match (&a.what, &b.what) {
            (What::Tab(x), What::Tab(y)) => x.cmp(y),
            (What::Bookmark(_, _, ka), What::Bookmark(_, _, kb)) => ka.cmp(kb),
            (What::Page(ka, ea), What::Page(kb, eb)) => {
                eb.last.cmp(&ea.last).then_with(|| ka.cmp(kb))
            }
            // Different kinds were told apart above.
            _ => Ordering::Equal,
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

/// The host of a web page's key, with its port when it has one of its own; `None` for a page that
/// is not on the web (`about:`, `emblem:`).
fn host_of(key: &str) -> Option<&str> {
    let web = key.starts_with("https://") || key.starts_with("http://");
    let host = after_scheme(key).split(['/', '?', '#']).next()?;
    (web && !host.is_empty()).then_some(host)
}

/// The part of `host` that follows `typed` when `typed` is the start of it, with or without the
/// host's leading `www.` (empty when the host is typed in full): the rules in the module docs.
fn rest_of_host<'a>(typed: &str, host: &'a str) -> Option<&'a str> {
    let bare = without_www(host);
    // `w`, `ww` and `www.` are the start of every such host, so of none.
    let with_www = (typed.len() > 4).then_some(host);
    let rest = [Some(bare), with_www]
        .into_iter()
        .flatten()
        .find_map(|name| {
            let head = name.get(..typed.len())?;
            let rest = name.get(typed.len()..)?;
            head.eq_ignore_ascii_case(typed).then_some(rest)
        })?;
    let digits = typed.bytes().all(|b| b.is_ascii_digit());
    let is_ip = bare.starts_with(|c: char| c.is_ascii_digit())
        && bare
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'.' | b':'));
    let punycode = bare.starts_with("xn--") && without_www(typed).len() < 4;
    (!typed.is_empty() && !(digits && is_ip) && !punycode).then_some(rest)
}

/// The text to append to `typed`, the field's text as it is, so that it reads as the host of `site`
/// (empty when it does already); `None` when `typed` is not the start of it. A typed `https://` or
/// `http://` must be the site's own.
pub fn site_completion(typed: &str, site: &SiteUrl) -> Option<String> {
    let key = History::key(site);
    completion_in(typed, &key).map(str::to_owned)
}

/// `site_completion` over a page's key.
fn completion_in<'a>(typed: &str, key: &'a str) -> Option<&'a str> {
    let name = without_scheme(typed);
    let scheme = typed.get(..typed.len() - name.len())?;
    let same = key
        .get(..scheme.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(scheme));
    if !same {
        return None;
    }
    rest_of_host(name, host_of(key)?)
}

/// `lines` (what `rank` answered for `typed`) with the site whose host starts with `typed` put
/// first, as its home page with `inline: true`, when the person has visited or bookmarked one (the
/// module docs have the rules). The home page's own line further down goes, and there are still at
/// most `MAX_SUGGESTIONS`, the search line last. The caller leaves this out for a private tab.
pub fn with_site_first(
    typed: &str,
    lines: Vec<Suggestion>,
    history: &History,
    bookmarks: &BookmarkTree,
    now: Millis,
) -> Vec<Suggestion> {
    let Some(home) = best_site(typed, history, bookmarks, now) else {
        return lines;
    };
    let key = History::key(&home);
    let is_home = |url: &SiteUrl| History::key(url) == key;
    let title = bookmarks
        .links()
        .find(|(_, _, url)| is_home(url))
        .map(|(_, title, _)| title.to_owned())
        .or_else(|| history.entries.get(&key).map(|entry| entry.title.clone()))
        .unwrap_or_default();
    let mut out = vec![Suggestion::Url {
        url: home.clone(),
        title,
        inline: true,
    }];
    let (search, pages): (Vec<_>, Vec<_>) = lines
        .into_iter()
        .partition(|line| matches!(line, Suggestion::Search { .. }));
    out.extend(
        pages
            .into_iter()
            .filter(|line| match line {
                Suggestion::Url { url, .. } | Suggestion::Bookmark { url, .. } => !is_home(url),
                Suggestion::OpenTab { .. } | Suggestion::Search { .. } => true,
            })
            .take(MAX_SUGGESTIONS - 2),
    );
    out.extend(search);
    out
}

/// The home page of the best site whose host starts with `typed`.
fn best_site(
    typed: &str,
    history: &History,
    bookmarks: &BookmarkTree,
    now: Millis,
) -> Option<SiteUrl> {
    struct Site {
        whole: bool,
        score: f64,
        marked: bool,
    }
    // By the home page's key, so the order (and a tie) is the same every time.
    let mut sites: BTreeMap<String, (SiteUrl, Site)> = BTreeMap::new();
    let mut add = |url: &SiteUrl, rest: &str, visits: Option<f64>| {
        let home = url.origin();
        let (_, site) = sites.entry(History::key(&home)).or_insert((
            home,
            Site {
                whole: rest.is_empty(),
                score: 0.0,
                marked: false,
            },
        ));
        match visits {
            Some(score) => site.score += score,
            None if !site.marked => {
                site.marked = true;
                site.score += BOOKMARK_WEIGHT;
            }
            None => {}
        }
    };
    for (key, entry) in &history.entries {
        if let Some(rest) = completion_in(typed, key) {
            add(&entry.url, rest, Some(entry.frecency(now)));
        }
    }
    for (_, _, url) in bookmarks.links() {
        if let Some(rest) = completion_in(typed, &History::key(url)) {
            add(url, rest, None);
        }
    }
    let mut best: Option<(SiteUrl, Site)> = None;
    for (home, site) in sites.into_values() {
        let better = best.as_ref().is_none_or(|(_, b)| {
            (site.whole, site.score).partial_cmp(&(b.whole, b.score)) == Some(Ordering::Greater)
        });
        if better {
            best = Some((home, site));
        }
    }
    best.map(|(home, _)| home)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bookmarks::BookmarkTree;
    use crate::history::{Entry, HALF_LIFE_MS};

    const DAY: u64 = 24 * 60 * 60 * 1000;
    const NOW: Millis = Millis(100 * DAY);

    /// `rank` with no bookmarks: what most of these tests are about.
    fn rank(
        query: &str,
        history: &History,
        open: &[(TabId, &str, &str)],
        now: Millis,
    ) -> Vec<Suggestion> {
        super::rank(query, history, open, &BookmarkTree::new(), now)
    }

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
                Suggestion::Bookmark { url, .. } => url.as_str(),
                Suggestion::OpenTab { title, .. } => title.as_str(),
                Suggestion::Search { query } => query.as_str(),
            })
            .collect()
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

    /// What the field shows first for `typed`: `with_site_first` over `rank`.
    fn site(typed: &str, h: &History, marks: &BookmarkTree) -> Vec<Suggestion> {
        let lines = super::rank(typed, h, &[], marks, NOW);
        with_site_first(typed, lines, h, marks, NOW)
    }

    /// The home page `typed` goes to, if any.
    fn goes_to(typed: &str, h: &History) -> Option<String> {
        match site(typed, h, &BookmarkTree::new()).first() {
            Some(Suggestion::Url {
                url, inline: true, ..
            }) => Some(url.as_str().to_owned()),
            _ => None,
        }
    }

    #[test]
    fn the_start_of_a_visited_host_goes_to_its_home_page() {
        let mut h = History::default();
        visit(
            &mut h,
            "https://gemini.google.com/app/1?x=1",
            "Chat",
            1,
            NOW,
        );
        let home = Some("https://gemini.google.com/".to_owned());
        for typed in ["gemini", "GEM", "g", "gemini.google.com", "https://gem"] {
            assert_eq!(goes_to(typed, &h), home, "{typed}");
        }
        let got = site("gemini", &h, &BookmarkTree::new());
        assert_eq!(
            urls(&got),
            [
                "https://gemini.google.com/",
                "https://gemini.google.com/app/1?x=1",
                "gemini"
            ],
            "the page itself is still offered, and the search line is last"
        );
        // More typed than a host is a search, or an address of its own.
        for typed in [
            "gemini \u{e23}\u{e32}\u{e04}\u{e32}",
            "gemini ",
            " gemini",
            "google",
            "chat",
            "gemnii",
            "gemini.google.com/",
            "gemini.google.com/app",
            "http://gem",
            "https://",
            "",
        ] {
            assert_eq!(goes_to(typed, &h), None, "{typed:?}");
        }
    }

    #[test]
    fn www_is_not_needed_and_alone_completes_nothing() {
        let mut h = History::default();
        visit(&mut h, "https://www.github.com/rust-lang", "Rust", 3, NOW);
        let home = Some("https://www.github.com/".to_owned());
        for typed in ["git", "www.git", "WWW.github.com", "github.com"] {
            assert_eq!(goes_to(typed, &h), home, "{typed}");
        }
        for typed in ["w", "www", "www.", "hub"] {
            assert_eq!(goes_to(typed, &h), None, "{typed}");
        }
    }

    #[test]
    fn of_several_sites_the_most_used_wins_unless_one_is_typed_in_full() {
        let mut h = History::default();
        visit(&mut h, "https://github.com/", "", 3, NOW);
        visit(&mut h, "https://gitlab.com/a", "", 3, NOW);
        visit(&mut h, "https://gitlab.com/b", "", 3, NOW);
        assert_eq!(goes_to("git", &h).as_deref(), Some("https://gitlab.com/"));
        // A bookmark is worth some visits, once however many of its pages are kept.
        let one = marks(&[("GitHub", "https://github.com/x")]);
        assert_eq!(
            urls(&site("git", &h, &one)).first(),
            Some(&"https://github.com/")
        );
        visit(&mut h, "https://a.co.example/", "", 90, NOW);
        visit(&mut h, "https://a.co/", "", 1, NOW);
        assert_eq!(goes_to("a.c", &h).as_deref(), Some("https://a.co.example/"));
        assert_eq!(goes_to("a.co", &h).as_deref(), Some("https://a.co/"));
    }

    #[test]
    fn a_bookmarked_site_is_enough_and_its_home_page_is_offered_once() {
        let deep = marks(&[("Doc", "https://docs.example/a/b")]);
        let got = site("doc", &History::default(), &deep);
        assert_eq!(
            urls(&got),
            ["https://docs.example/", "https://docs.example/a/b", "doc"]
        );
        let mut h = History::default();
        visit(&mut h, "https://docs.example/", "Home", 1, NOW);
        let home = marks(&[("My docs", "https://docs.example/")]);
        let got = site("doc", &h, &home);
        assert_eq!(urls(&got), ["https://docs.example/", "doc"]);
        assert!(
            matches!(got.first(), Some(Suggestion::Url { title, inline: true, .. }) if title == "My docs")
        );
    }

    #[test]
    fn the_site_first_keeps_the_cap_and_the_search_line_and_the_tab() {
        let mut h = History::default();
        for n in 0..20 {
            visit(&mut h, &format!("https://site.test/{n}"), "", 2, NOW);
        }
        let got = site("site", &h, &BookmarkTree::new());
        assert_eq!(got.len(), MAX_SUGGESTIONS);
        assert_eq!(urls(&got).first(), Some(&"https://site.test/"));
        assert!(matches!(got.last(), Some(Suggestion::Search { query }) if query == "site"));
        let inline = |s: &Suggestion| matches!(s, Suggestion::Url { inline: true, .. });
        assert_eq!(got.iter().filter(|s| inline(s)).count(), 1);
        // The home page open in a tab: Return still goes there, the tab is the next line.
        let open = [(TabId(1), "Site", "https://site.test/")];
        let none = BookmarkTree::new();
        let lines = super::rank("site", &h, &open, &none, NOW);
        let got = with_site_first("site", lines, &h, &none, NOW);
        assert!(got.first().is_some_and(inline));
        assert!(matches!(got.get(1), Some(Suggestion::OpenTab { .. })));
    }

    #[test]
    fn site_completion_text() {
        let rest = |typed: &str, site: &str| site_completion(typed, &url(site));
        let u = "https://www.github.com/rust-lang?tab=1";
        assert_eq!(rest("git", u).as_deref(), Some("hub.com"));
        assert_eq!(rest("Git", u).as_deref(), Some("hub.com"));
        assert_eq!(rest("www.gi", u).as_deref(), Some("thub.com"));
        assert_eq!(rest("github.com", u).as_deref(), Some(""));
        assert_eq!(rest("github.com/rust", u), None);
        assert_eq!(
            rest("local", "http://localhost:3000/x").as_deref(),
            Some("host:3000")
        );
        // Punycode is completed only for one who types it, and other text never splits it.
        let idn = "https://b\u{fc}cher.de/";
        assert_eq!(rest("xn--b", idn).as_deref(), Some("cher-kva.de"));
        for typed in ["x", "xn", "b\u{fc}cher", "xn--b\u{fc}"] {
            assert_eq!(rest(typed, idn), None, "{typed}");
        }
        // A number is not the start of an IP address, but may be of a name.
        assert_eq!(rest("192", "http://192.168.1.1/"), None);
        assert_eq!(
            rest("192.", "http://192.168.1.1/").as_deref(),
            Some("168.1.1")
        );
        assert_eq!(rest("9", "https://9gag.com/").as_deref(), Some("gag.com"));
        // Credentials are never part of it, nor is a page that is not on the web.
        let c = "https://user:pw@example.com/";
        assert_eq!(rest("us", c), None);
        assert_eq!(rest("exa", c).as_deref(), Some("mple.com"));
        assert_eq!(rest("set", "emblem://settings"), None);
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

    /// Task 17: a tab hides its page's history entry only when the tab is shown. Eight tabs match
    /// and only seven fit; the one that is cut shows a page visited a hundred times, whose history
    /// entry (it scores above every tab) is offered instead of being hidden by a tab nobody sees.
    #[test]
    fn a_tab_cut_from_the_top_seven_does_not_hide_its_history_entry() {
        let mut h = History::default();
        visit(&mut h, "https://popular.test/", "Popular site", 100, NOW);
        let titles: Vec<String> = (0..8).map(|i| format!("site tab {i}")).collect();
        let urls_of: Vec<String> = (0..8)
            .map(|i| {
                if i == 7 {
                    "https://popular.test/".to_owned()
                } else {
                    format!("https://tab{i}.test/")
                }
            })
            .collect();
        let open: Vec<(TabId, &str, &str)> = (0..8)
            .map(|i| {
                (
                    TabId(u64::try_from(i).unwrap() + 1),
                    titles[i].as_str(),
                    urls_of[i].as_str(),
                )
            })
            .collect();
        let got = rank("site", &h, &open, NOW);
        assert_eq!(got.len(), MAX_SUGGESTIONS);
        assert_eq!(
            got[0],
            Suggestion::Url {
                url: url("https://popular.test/"),
                title: "Popular site".to_owned(),
                inline: false
            },
            "{got:?}"
        );
        let tabs: Vec<TabId> = got
            .iter()
            .filter_map(|s| match s {
                Suggestion::OpenTab { id, .. } => Some(*id),
                _ => None,
            })
            .collect();
        assert_eq!(tabs, (1..=6).map(TabId).collect::<Vec<_>>());
        // When the tab is shown, it still hides the entry: with seven tabs, the popular page's
        // tab is one of them and its history entry is not offered a second time.
        let got = rank("site", &h, &open[1..], NOW);
        assert!(
            got.iter()
                .any(|s| matches!(s, Suggestion::OpenTab { id, .. } if *id == TabId(8))),
            "{got:?}"
        );
        assert!(
            !got.iter().any(|s| matches!(s, Suggestion::Url { .. })),
            "{got:?}"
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

    // ---- bookmarks ------------------------------------------------------------------------

    fn marks(pages: &[(&str, &str)]) -> BookmarkTree {
        let mut t = BookmarkTree::new();
        for (title, page) in pages {
            t.add(BookmarkTree::BAR, title, &url(page)).unwrap();
        }
        t
    }

    fn kinds(s: &[Suggestion]) -> Vec<&'static str> {
        s.iter()
            .map(|s| match s {
                Suggestion::Url { .. } => "url",
                Suggestion::Bookmark { .. } => "bookmark",
                Suggestion::OpenTab { .. } => "tab",
                Suggestion::Search { .. } => "search",
            })
            .collect()
    }

    #[test]
    fn a_bookmark_is_suggested_with_its_title_and_address() {
        let t = marks(&[("The Rust Book", "https://doc.rust-lang.org/book/")]);
        // By its address, and by its title.
        for q in ["rust-lang", "rust book"] {
            let got = super::rank(q, &History::default(), &[], &t, NOW);
            assert_eq!(
                got,
                [
                    Suggestion::Bookmark {
                        url: url("https://doc.rust-lang.org/book/"),
                        title: "The Rust Book".to_owned()
                    },
                    Suggestion::Search {
                        query: q.to_owned()
                    },
                ],
                "{q}"
            );
        }
        assert_eq!(
            kinds(&super::rank("zzzzz", &History::default(), &[], &t, NOW)),
            ["search"]
        );
    }

    #[test]
    fn a_page_in_every_source_is_shown_once_as_the_tab_then_the_bookmark_then_history() {
        let mut h = History::default();
        let page = "https://github.com/rust";
        visit(&mut h, page, "GitHub Rust", 3, NOW);
        let t = marks(&[("GitHub Rust", page)]);
        let open = [(TabId(4), "GitHub Rust", page)];
        // All three: the tab.
        let got = super::rank("github", &h, &open, &t, NOW);
        assert_eq!(kinds(&got), ["tab", "search"], "{got:?}");
        // Bookmarked and visited: the bookmark.
        let got = super::rank("github", &h, &[], &t, NOW);
        assert_eq!(kinds(&got), ["bookmark", "search"], "{got:?}");
        // Only visited: history.
        let got = super::rank("github", &h, &[], &BookmarkTree::new(), NOW);
        assert_eq!(kinds(&got), ["url", "search"], "{got:?}");
        // The fragment and the credentials do not make it another page.
        let t = marks(&[("GitHub Rust", "https://u:p@github.com/rust#readme")]);
        let got = super::rank("github", &h, &[], &t, NOW);
        assert_eq!(kinds(&got), ["bookmark", "search"], "{got:?}");
        let got = super::rank("github", &h, &open, &t, NOW);
        assert_eq!(kinds(&got), ["tab", "search"], "{got:?}");
    }

    #[test]
    fn a_bookmark_in_two_folders_is_shown_once() {
        let mut t = marks(&[("Docs", "https://docs.test/")]);
        let f = t.new_folder(BookmarkTree::ROOT, "F").unwrap();
        t.add(f, "Docs", &url("https://docs.test/")).unwrap();
        let got = super::rank("docs", &History::default(), &[], &t, NOW);
        assert_eq!(kinds(&got), ["bookmark", "search"], "{got:?}");
    }

    #[test]
    fn a_bookmark_outranks_a_page_seen_once_but_not_an_open_tab() {
        let mut h = History::default();
        visit(&mut h, "https://seen.test/docs", "Docs once", 1, NOW);
        let t = marks(&[("Docs saved", "https://saved.test/docs")]);
        let got = super::rank("docs", &h, &[], &t, NOW);
        assert_eq!(kinds(&got), ["bookmark", "url", "search"], "{got:?}");
        let open = [(TabId(1), "Docs open", "https://open.test/docs")];
        let got = super::rank("docs", &h, &open, &t, NOW);
        assert_eq!(kinds(&got), ["tab", "bookmark", "url", "search"], "{got:?}");
        // A page visited again and again still wins over a bookmark nobody opens.
        let mut busy = History::default();
        visit(&mut busy, "https://busy.test/docs", "Docs busy", 400, NOW);
        let got = super::rank("docs", &busy, &[], &t, NOW);
        assert_eq!(kinds(&got), ["url", "bookmark", "search"], "{got:?}");
    }

    #[test]
    fn a_bookmark_keeps_the_better_of_its_own_and_its_visits_score() {
        // A page visited a lot, and bookmarked too: it is shown as the bookmark, but it does not
        // fall below a page that was visited less.
        let mut h = History::default();
        visit(&mut h, "https://busy.test/docs", "Docs busy", 400, NOW);
        visit(&mut h, "https://other.test/docs", "Docs other", 30, NOW);
        let t = marks(&[("Docs busy", "https://busy.test/docs")]);
        let got = super::rank("docs", &h, &[], &t, NOW);
        assert_eq!(
            urls(&got),
            ["https://busy.test/docs", "https://other.test/docs", "docs"],
            "{got:?}"
        );
        assert_eq!(kinds(&got), ["bookmark", "url", "search"]);
    }

    #[test]
    fn bookmarks_keep_the_cap_of_eight() {
        let pages: Vec<(String, String)> = (0..30)
            .map(|i| (format!("Site {i}"), format!("https://site{i}.test/")))
            .collect();
        let refs: Vec<(&str, &str)> = pages
            .iter()
            .map(|(t, u)| (t.as_str(), u.as_str()))
            .collect();
        let t = marks(&refs);
        let mut h = History::default();
        for i in 0..30 {
            visit(
                &mut h,
                &format!("https://hist{i}.test/site"),
                "Site",
                2,
                NOW,
            );
        }
        let got = super::rank("site", &h, &[], &t, NOW);
        assert_eq!(got.len(), MAX_SUGGESTIONS);
        assert!(matches!(got.last(), Some(Suggestion::Search { .. })));
        // Best first, the search line last, and never a page twice.
        let mut seen: Vec<&str> = urls(&got);
        let n = seen.len();
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(seen.len(), n);
    }
}
