//! A soft speed check for `rank`: it runs on every keystroke over up to 10_000 history entries and
//! as many as 20_000 bookmarks.
//!
//! It lives under `tests/` because the purity gate keeps `std::time` out of `src/` (L2 takes
//! time as `Millis`); a test is the one place that may read a real clock. The bound is generous
//! on purpose and is set for the unoptimised test build: there the slowest query here takes
//! about 100 ms (25 ms before the 20_000 bookmarks were added) and a release build takes about
//! 7 ms. It is there to catch an accidental O(n^2) or a per-candidate allocation, not to
//! benchmark. Each query is timed three times and the best run counts, so a busy machine has to be
//! busy for the whole of it to fail.

use std::error::Error;
use std::time::{Duration, Instant};

use emblem_domain::address::rank;
use emblem_domain::bookmarks::{BookmarkTree, MAX_NODES};
use emblem_domain::history::{Entry, HISTORY_CAP, History};
use emblem_primitives::{Millis, SiteUrl, TabId};

const BOUND: Duration = Duration::from_millis(200);

fn big_history() -> Result<History, Box<dyn Error>> {
    let mut history = History::default();
    for i in 0..HISTORY_CAP {
        let text = format!(
            "https://www.site{i}.example{}.com/articles/{i}/how-to-fuzzy-match-things?page={}",
            i % 97,
            i % 13
        );
        let url = SiteUrl::parse(&text)?;
        let entry = Entry {
            url: url.clone(),
            title: format!("Article {i}: how to fuzzy match things on site {i}"),
            count: u32::try_from(1 + i % 40)?,
            last: Millis(u64::try_from(i)? * 60_000),
        };
        history.entries.insert(History::key(&url), entry);
    }
    assert_eq!(history.len(), HISTORY_CAP);
    Ok(history)
}

/// A full tree: `MAX_NODES` nodes in folders of a hundred, titles and addresses like the history's.
fn big_bookmarks() -> Result<BookmarkTree, Box<dyn Error>> {
    let mut tree = BookmarkTree::new();
    let mut folder = BookmarkTree::BAR;
    let mut n = 0_usize;
    while tree.len() < MAX_NODES {
        if n.is_multiple_of(100) {
            folder = tree.new_folder(BookmarkTree::ROOT, &format!("Folder {n}"))?;
        } else {
            let page = SiteUrl::parse(&format!(
                "https://www.mark{n}.example{}.org/saved/{n}/how-to-fuzzy-match-things",
                n % 89
            ))?;
            tree.add(
                folder,
                &format!("Saved {n}: how to fuzzy match things"),
                &page,
            )?;
        }
        n += 1;
    }
    assert_eq!(tree.len(), MAX_NODES);
    Ok(tree)
}

#[test]
fn ranking_10000_entries_and_20000_bookmarks_finishes_in_a_sane_time() -> Result<(), Box<dyn Error>>
{
    let history = big_history()?;
    let bookmarks = big_bookmarks()?;
    let titles: Vec<String> = (0..30)
        .map(|i| format!("Open tab {i} about fuzzy"))
        .collect();
    let open: Vec<(TabId, &str, &str)> = titles
        .iter()
        .enumerate()
        .map(|(i, t)| {
            (
                TabId(u64::try_from(i).unwrap() + 1),
                t.as_str(),
                "https://tabs.example.org/some/page",
            )
        })
        .collect();
    let now = Millis(10_000 * 60_000 + 3_600_000);

    // A letter (everything matches), a word, a typo, a long query, a query nothing matches.
    for query in [
        "a",
        "site",
        "arcticles",
        "how to fuzzy match",
        "example42.com/art",
        "zzzzzzzz",
    ] {
        let best = (0..3)
            .map(|_| {
                let start = Instant::now();
                let got = rank(query, &history, &open, &bookmarks, now);
                let elapsed = start.elapsed();
                assert!(!got.is_empty() && got.len() <= 8, "{query}: {}", got.len());
                elapsed
            })
            .min()
            .unwrap();
        eprintln!("rank({query:?}) over {HISTORY_CAP} entries and {MAX_NODES} bookmarks: {best:?}");
        assert!(
            best < BOUND,
            "rank({query:?}) took {best:?}, over {BOUND:?}"
        );
    }
    Ok(())
}
