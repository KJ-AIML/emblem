//! A soft speed check for `rank`: it runs on every keystroke over up to 10_000 history entries.
//!
//! It lives under `tests/` because the purity gate keeps `std::time` out of `src/` (L2 takes
//! time as `Millis`); a test is the one place that may read a real clock. The bound is generous
//! on purpose and is set for the unoptimised test build: there the slowest query here takes
//! about 25 ms and a release build takes about 3 ms. It is there to catch an accidental O(n^2)
//! or a per-candidate allocation, not to benchmark. Each query is timed three times and the best run counts, so a busy machine has to
//! be busy for the whole of it to fail.

use std::error::Error;
use std::time::{Duration, Instant};

use emblem_domain::address::rank;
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

#[test]
fn ranking_10000_entries_finishes_in_a_sane_time() -> Result<(), Box<dyn Error>> {
    let history = big_history()?;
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
                let got = rank(query, &history, &open, now);
                let elapsed = start.elapsed();
                assert!(!got.is_empty() && got.len() <= 8, "{query}: {}", got.len());
                elapsed
            })
            .min()
            .unwrap();
        eprintln!("rank({query:?}) over {HISTORY_CAP} entries: {best:?}");
        assert!(
            best < BOUND,
            "rank({query:?}) took {best:?}, over {BOUND:?}"
        );
    }
    Ok(())
}
