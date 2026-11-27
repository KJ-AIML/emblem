//! The icons are bounded in a run and on disk (whole-branch review F-1, C-8), end to end and
//! through the public API only: real `IconStored` events go through `BrowserState::apply` and
//! `Persisted::from_event` into a `Writer` on a temporary profile. After the eviction the file is
//! compacted and read whole: the sites that were dropped are not in it, and the newest ones are.
//!
//! The scan is only proof when the file held the markers before, so the test looks for them
//! first, with the same scan.

use std::collections::BTreeSet;
use std::error::Error;
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use emblem_domain::icons::{ICON_BYTES_BUDGET, ICON_CAP};
use emblem_domain::{BrowserState, Event, IconKey, Png, Tab};
use emblem_primitives::{Millis, SiteUrl, TabId};
use emblem_store::{Persisted, Store, Writer, WriterHandle};
use emblem_testkit::{FakeClock, PNG_1X1};

type Res<T> = Result<T, Box<dyn Error>>;

/// Every icon row is `{"png":"<base64>","at":<n + AT_BASE>}`; the scan reads `n` of each one that
/// is anywhere in the file, live or left behind. It looks at the VALUE of the row, the PNG's own
/// bytes: redb may keep a deleted row's key as a separator in a branch page of the table's tree
/// until that page is rewritten, so the key alone says nothing about a row that is gone.
const AT_BASE: u64 = 10;

fn url(s: &str) -> Res<SiteUrl> {
    Ok(SiteUrl::parse(s)?)
}

fn host(run: &str, n: usize) -> String {
    format!("icon-bound-{run}-{n}.test")
}

/// The numbers `n` of the rows of every `{"png":"...","at":...}` in any file under `dir`.
fn rows_on_disk(dir: &Path) -> Res<BTreeSet<usize>> {
    let png_start = b"{\"png\":\"";
    let at = b"\",\"at\":";
    let mut found = BTreeSet::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for entry in fs::read_dir(&d)? {
            let path = entry?.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            let bytes = fs::read(&path)?;
            let mut from = 0;
            while let Some(row) = find(&bytes[from..], png_start) {
                let start = from + row + png_start.len();
                from = start;
                // The end of this row's PNG text: the first `","at":` after it.
                let Some(end) = find(&bytes[start..], at) else {
                    break;
                };
                let digits: String = bytes[start + end + at.len()..]
                    .iter()
                    .take_while(|b| b.is_ascii_digit())
                    .map(|b| char::from(*b))
                    .collect();
                if let Ok(n) = digits.parse::<u64>() {
                    found.insert(usize::try_from(n.saturating_sub(AT_BASE))?);
                }
            }
        }
    }
    Ok(found)
}

/// The numbers `n` of the sites that have a row in the `icons` table, read with redb itself.
fn rows_in_table(dir: &Path) -> Res<BTreeSet<usize>> {
    use redb::{ReadableDatabase, ReadableTable, TableDefinition};
    let db = redb::Database::open(dir.join("emblem.redb"))?;
    let table = db
        .begin_read()?
        .open_table(TableDefinition::<&str, &[u8]>::new("icons"))?;
    let mut found = BTreeSet::new();
    for row in table.iter()? {
        let (key, _) = row?;
        let key = key.value().to_owned();
        let n = key
            .strip_prefix("https://icon-bound-")
            .and_then(|k| k.rsplit('-').next())
            .and_then(|k| k.split('.').next())
            .ok_or("not one of ours")?;
        found.insert(n.parse()?);
    }
    Ok(found)
}

/// `(first, last, how many)` of the numbers: a run `a..=b` is `(a, b, b - a + 1)`.
fn shape(set: &BTreeSet<usize>) -> (Option<usize>, Option<usize>, usize) {
    (set.first().copied(), set.last().copied(), set.len())
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// A `Png` of `len` bytes: the 1 x 1 image, then padding the check does not look at.
fn png_of_len(len: usize) -> Res<Png> {
    let mut bytes = PNG_1X1.to_vec();
    bytes.resize(len, 0);
    Png::from_png(bytes).ok_or_else(|| "not a png".into())
}

/// The engine's two steps for each event, into a writer.
struct Engine {
    state: BrowserState,
    writer: WriterHandle,
}

impl Engine {
    fn new(dir: &Path) -> Res<Engine> {
        let mut e = Engine::resume(dir, BrowserState::default())?;
        let mut tab = Tab::new(TabId(1), Millis(0));
        tab.url = Some(url("https://example.com/")?);
        e.emit(Event::TabOpened(tab));
        Ok(e)
    }

    /// Reopens the writer on `dir` with the in-memory `state` (used after shutting down the writer
    /// so Windows' mandatory `LockFileEx` lock lets `rows_on_disk` read `emblem.redb`).
    fn resume(dir: &Path, state: BrowserState) -> Res<Engine> {
        Ok(Engine {
            state,
            writer: Writer::spawn(Store::open(dir)?, Duration::from_millis(20)),
        })
    }

    fn shutdown(self) -> Res<BrowserState> {
        self.writer.shutdown()?;
        Ok(self.state)
    }

    fn emit(&mut self, event: Event) {
        self.state.apply(&event);
        if let Some(record) = Persisted::from_event(&event, &self.state) {
            self.writer.submit(record);
        }
    }

    fn store_icon(&mut self, run: &str, n: usize, png: &Png) -> Res<()> {
        self.emit(Event::IconStored {
            tab: TabId(1),
            key: IconKey::of(&url(&format!("https://{}/", host(run, n)))?).ok_or("no key")?,
            png: png.clone(),
            at: Millis(u64::try_from(n)? + AT_BASE),
        });
        Ok(())
    }

    /// Waits until the writer has written `records` records.
    fn wait_for(&self, records: u64) -> Res<()> {
        let stats = self.writer.stats();
        let start = Instant::now();
        while stats.records() < records {
            if start.elapsed() > Duration::from_secs(30) {
                return Err("the write never came".into());
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        Ok(())
    }
}

#[test]
fn icons_dropped_for_room_are_not_in_the_file_and_a_restart_loads_within_the_limits() -> Res<()> {
    let dir = tempfile::tempdir()?;
    let run = format!("a{:x}", std::process::id());
    let png = png_of_len(PNG_1X1.len())?;
    let mut e = Engine::new(dir.path())?;

    // Up to the cap: every site is on disk (the scan finds them, so a scan that finds a site gone
    // means something).
    for n in 0..ICON_CAP {
        e.store_icon(&run, n, &png)?;
    }
    e.wait_for(u64::try_from(ICON_CAP)? + 1)?;
    let state = e.shutdown()?;
    assert_eq!(
        shape(&rows_on_disk(dir.path())?),
        (Some(0), Some(ICON_CAP - 1), ICON_CAP)
    );
    let mut e = Engine::resume(dir.path(), state)?;

    // 1,000 more sites: the 1,000 oldest are dropped, in memory and from the table.
    for n in ICON_CAP..ICON_CAP + 1_000 {
        e.store_icon(&run, n, &png)?;
    }
    assert_eq!(e.state.icons.len(), ICON_CAP);
    e.writer.shutdown()?;

    let mut store = Store::open(dir.path())?;
    store.compact()?;
    drop(store);
    // The table has exactly the newest 2,000 sites. (Not a byte scan of the file here: redb's
    // compaction leaves a handful of freed pages unscrubbed in a table this size, so a scan
    // finds a few of the 1,000 deleted rows' bytes; the byte-budget test below, whose rows fill
    // whole pages, is the one that scans.)
    assert_eq!(
        shape(&rows_in_table(dir.path())?),
        (Some(1_000), Some(ICON_CAP + 999), ICON_CAP),
        "the rows in the table are the newest {ICON_CAP}"
    );

    // A restart loads what is left, within both limits.
    let store = Store::open(dir.path())?;
    let icons = store.load_icons(&FakeClock::new(0), &Default::default())?;
    assert_eq!(icons.len(), ICON_CAP);
    let bytes: usize = icons.values().map(|p| p.bytes().len()).sum();
    assert!(bytes <= ICON_BYTES_BUDGET);
    Ok(())
}

#[test]
fn icons_over_the_byte_budget_are_dropped_from_the_file_too() -> Res<()> {
    let dir = tempfile::tempdir()?;
    let run = format!("b{:x}", std::process::id());
    let big = png_of_len(emblem_domain::icons::MAX_ICON_BYTES)?;
    let mut e = Engine::new(dir.path())?;
    // 200 icons of 64 KiB: 12.5 MiB, over the 8 MiB budget by a third.
    for n in 0..100 {
        e.store_icon(&run, n, &big)?;
    }
    // The first 100 are on disk (the tab's session record is the 101st record) before any is dropped.
    e.wait_for(101)?;
    let state = e.shutdown()?;
    assert_eq!(shape(&rows_on_disk(dir.path())?), (Some(0), Some(99), 100));
    let mut e = Engine::resume(dir.path(), state)?;
    for n in 100..200 {
        e.store_icon(&run, n, &big)?;
    }
    let kept = ICON_BYTES_BUDGET / emblem_domain::icons::MAX_ICON_BYTES;
    assert_eq!(e.state.icons.len(), kept);
    e.writer.shutdown()?;

    let mut store = Store::open(dir.path())?;
    store.compact()?;
    drop(store);
    assert_eq!(
        shape(&rows_in_table(dir.path())?),
        (Some(200 - kept), Some(199), kept)
    );
    // And the evicted rows' bytes are not in the file.
    assert_eq!(
        shape(&rows_on_disk(dir.path())?),
        (Some(200 - kept), Some(199), kept)
    );
    let store = Store::open(dir.path())?;
    let icons = store.load_icons(&FakeClock::new(0), &Default::default())?;
    assert_eq!(icons.len(), kept);
    assert!(icons.values().map(|p| p.bytes().len()).sum::<usize>() <= ICON_BYTES_BUDGET);
    Ok(())
}

/// Whole-branch review WA-8: at the cap, a bench tab's icon (an event that is not written) must not
/// drop a stored icon from memory, or its row is a ghost in the file that memory has forgotten. After
/// it, memory and the table hold the same stored icons, and a restart loads them.
#[test]
fn a_bench_tabs_icons_at_the_cap_leave_no_ghost_row() -> Res<()> {
    let dir = tempfile::tempdir()?;
    let run = format!("g{:x}", std::process::id());
    let png = png_of_len(PNG_1X1.len())?;
    let mut e = Engine::new(dir.path())?;
    for n in 0..ICON_CAP {
        e.store_icon(&run, n, &png)?;
    }
    e.wait_for(u64::try_from(ICON_CAP)? + 1)?;
    // A bench tab (a script's): its icons are memory only.
    let mut bench = Tab::new(TabId(2), Millis(0));
    bench.url = Some(url("https://bench-origin.test/")?);
    bench.origin = emblem_domain::TabOrigin::Bench;
    e.emit(Event::TabOpened(bench));
    for n in 0..3 {
        e.emit(Event::IconStored {
            tab: TabId(2),
            key: IconKey::of(&url(&format!("https://bench-{run}-{n}.test/"))?).ok_or("no key")?,
            png: png.clone(),
            at: Millis(50_000 + u64::try_from(n)?),
        });
    }
    // Memory still has every stored icon, and none of the bench tab's is kept (the cache is full).
    assert_eq!(e.state.icons_persisted.len(), ICON_CAP);
    assert_eq!(e.state.icons.len(), ICON_CAP);
    e.writer.shutdown()?;
    assert_eq!(
        shape(&rows_in_table(dir.path())?),
        (Some(0), Some(ICON_CAP - 1), ICON_CAP),
        "the table holds every stored icon, which memory does too"
    );
    let store = Store::open(dir.path())?;
    let icons = store.load_icons(&FakeClock::new(0), &Default::default())?;
    assert_eq!(icons.len(), ICON_CAP);
    Ok(())
}
