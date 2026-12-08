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
//!
//! A machine that is busy for the whole of it (a render, a build, a browser, load average above
//! the core count) used to fail it all the same (#64: 235 to 341 ms against 200 ms with nothing
//! wrong in the code). So the bound scales with how slow the machine is *right then*, measured
//! by a fixed CPU task (`machine_speed`) just before each query: on a quiet machine the bound is
//! the 200 ms it always was; on a machine that runs the task three times slower it is 600 ms.
//! The slowdown is capped (`MAX_SLOWDOWN`), so an O(n^2) that is a hundred times slower still
//! fails on any machine.

use std::error::Error;
use std::time::{Duration, Instant};

use emblem_domain::address::rank;
use emblem_domain::bookmarks::{BookmarkTree, MAX_NODES};
use emblem_domain::history::{Entry, HISTORY_CAP, History};
use emblem_primitives::{Millis, SiteUrl, TabId};

const BOUND: Duration = Duration::from_millis(200);

/// What `machine_speed` takes on a quiet machine: 66.5 to 67.8 ms over 48 runs on the author's Mac
/// (Apple Silicon, the same unoptimised test build), where the slowest query takes 100 ms. The
/// GitHub runners took 221 to 241 ms for that query (#64), so they run this task about 2.2 to 2.4
/// times slower, and their bound comes to about 450 to 480 ms. A slower machine than this scales
/// the bound up; a faster one never lowers it below `BOUND`.
const QUIET_SPEED: Duration = Duration::from_millis(66);
/// The most the bound is scaled up: more than that is a regression, not a busy machine.
const MAX_SLOWDOWN: f64 = 4.0;

/// How fast this machine is now: the best of five runs of a fixed CPU task (sorting 300_000
/// pseudo-random numbers), so a machine busy for the whole of it shows as slow and one that is
/// busy for a moment does not.
fn machine_speed() -> Duration {
    (0..5)
        .map(|_| {
            let start = Instant::now();
            let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
            let mut numbers: Vec<u64> = (0..300_000)
                .map(|_| {
                    x ^= x << 13;
                    x ^= x >> 7;
                    x ^= x << 17;
                    x
                })
                .collect();
            numbers.sort_unstable();
            let sum = numbers
                .iter()
                .step_by(997)
                .fold(0_u64, |a, b| a.wrapping_add(*b));
            std::hint::black_box(sum);
            start.elapsed()
        })
        .min()
        .unwrap_or_default()
}

/// The bound for a query now: `BOUND`, scaled by how much slower than `QUIET_SPEED` the machine
/// is (never below 1, never above `MAX_SLOWDOWN`).
fn bound_now(speed: Duration) -> Duration {
    let slowdown = speed.as_secs_f64() / QUIET_SPEED.as_secs_f64();
    BOUND.mul_f64(slowdown.clamp(1.0, MAX_SLOWDOWN))
}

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
        let speed = machine_speed();
        let bound = bound_now(speed);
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
        eprintln!(
            "rank({query:?}) over {HISTORY_CAP} entries and {MAX_NODES} bookmarks: {best:?} \
             (machine speed {speed:?}, bound {bound:?})"
        );
        assert!(
            best < bound,
            "rank({query:?}) took {best:?}, over {bound:?} (machine speed {speed:?})"
        );
    }
    Ok(())
}

#[test]
fn the_bound_follows_the_machine_and_is_capped() {
    // A quiet machine, or a faster one: the 200 ms it always was.
    assert_eq!(bound_now(QUIET_SPEED), BOUND);
    assert_eq!(bound_now(Duration::ZERO), BOUND);
    // A machine three times slower gets three times the time.
    assert_eq!(bound_now(QUIET_SPEED * 3), BOUND * 3);
    // A machine a hundred times slower is not an excuse: the cap holds.
    assert_eq!(bound_now(QUIET_SPEED * 100), BOUND.mul_f64(MAX_SLOWDOWN));
}
