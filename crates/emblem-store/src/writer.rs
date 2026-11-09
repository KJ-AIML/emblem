//! The debounced writer: one background thread that takes `Persisted<Record>`s and writes them
//! at most once per debounce interval.
//!
//! - It runs on one `std::thread`, fed through a `std::sync::mpsc` channel.
//! - **A session and a settings record coalesce**: only the latest of each is kept while it
//!   waits. **A visit is kept per page**: a visit record holds the page's whole history entry,
//!   so the later record of a page says everything the earlier one did, and the disk gets the
//!   same rows as if each had been written in turn. That bounds what waits (the pages visited,
//!   not the visits made), also while writes keep failing.
//! - The first record after a quiet time opens a window of `debounce`; everything that arrives
//!   in the window is written together, in one transaction, when it closes. So there is never
//!   more than one write per `debounce`, and a record waits at most `debounce`. The engine
//!   passes 1_000 ms (ADR-001 F5: the session is written once a second at most, so a crash
//!   loses at most a second).
//! - `WriterHandle::shutdown` (and dropping the handle) writes what is pending at once, joins
//!   the thread and reports the first write error.
//! - **A failed write never panics the thread.** A record that is over 16 MiB can never be
//!   written, so it is dropped (the rest of its window is still written). Any other failure
//!   keeps the pending records, and they are tried again in the next window (a newer session or
//!   settings record replaces the old one on the way). The first error is kept and comes back
//!   from `shutdown`.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::persisted::{Persisted, Record};
use crate::tx::ProfileTx;
use crate::{Store, StoreError};

/// The write counters, readable from any thread. Cloning gives another view of the same
/// counters, so a clone taken before `shutdown` still reads the final numbers after it.
#[derive(Debug, Clone, Default)]
pub struct WriterStats {
    inner: Arc<Counters>,
}

#[derive(Debug, Default)]
struct Counters {
    writes: AtomicU64,
    records: AtomicU64,
    failed: AtomicU64,
}

impl WriterStats {
    /// How many write transactions the writer has committed. One per window, however many
    /// records the window held.
    pub fn writes(&self) -> u64 {
        self.inner.writes.load(Ordering::Relaxed)
    }

    /// How many records those transactions held in all: a session or settings record that was
    /// replaced while it waited is not counted, since it was never written.
    pub fn records(&self) -> u64 {
        self.inner.records.load(Ordering::Relaxed)
    }

    /// How many write errors the writer has met: a transaction that failed, or a record that
    /// was refused for its size.
    pub fn failed_writes(&self) -> u64 {
        self.inner.failed.load(Ordering::Relaxed)
    }
}

enum Msg {
    Record(Persisted<Record>),
    Shutdown,
}

/// The writer. `Writer::spawn` is the one way to start it.
pub struct Writer;

impl Writer {
    /// Starts the writer thread. It owns `store` until it ends; `debounce` is the longest a
    /// record waits and the least between two writes.
    pub fn spawn(store: Store, debounce: Duration) -> WriterHandle {
        let (tx, rx) = mpsc::channel();
        let stats = WriterStats::default();
        let core = Core {
            store,
            debounce,
            pending: Pending::default(),
            stats: stats.clone(),
            first_error: None,
        };
        let spawned = std::thread::Builder::new()
            .name("emblem-store-writer".to_owned())
            .spawn(move || core.run(&rx));
        let (join, start_error) = match spawned {
            Ok(join) => (Some(join), None),
            // No thread: nothing will be written, and `shutdown` says so. (The store went with
            // the closure and is dropped, which frees the lock.)
            Err(e) => (
                None,
                Some(StoreError::Io(format!(
                    "the writer thread did not start: {e}"
                ))),
            ),
        };
        WriterHandle {
            tx,
            join,
            stats,
            start_error,
        }
    }
}

/// What the writer thread owns.
struct Core {
    store: Store,
    debounce: Duration,
    pending: Pending,
    stats: WriterStats,
    first_error: Option<StoreError>,
}

/// The records that wait for the window to close.
#[derive(Default)]
struct Pending {
    /// Only the latest session.
    session: Option<Persisted<Record>>,
    /// Only the latest settings.
    settings: Option<Persisted<Record>>,
    /// The latest record of each page, by `History::key`.
    visits: BTreeMap<String, Persisted<Record>>,
    /// The latest icon of each site, by its key.
    icons: BTreeMap<String, Persisted<Record>>,
    /// The latest record of each download, by its id.
    downloads: BTreeMap<emblem_primitives::DownloadId, Persisted<Record>>,
}

impl Pending {
    fn add(&mut self, record: Persisted<Record>) {
        match record.get() {
            Record::Session(_) => self.session = Some(record),
            Record::Settings(_) => self.settings = Some(record),
            Record::Visit { key, .. } => {
                let key = key.clone();
                self.visits.insert(key, record);
            }
            Record::Icon { site, .. } => {
                let key = site.as_str().to_owned();
                self.icons.insert(key, record);
            }
            Record::Download { id, .. } => {
                let id = *id;
                self.downloads.insert(id, record);
            }
        }
    }

    fn iter(&self) -> impl Iterator<Item = &Persisted<Record>> {
        self.session
            .iter()
            .chain(self.settings.iter())
            .chain(self.visits.values())
            .chain(self.icons.values())
            .chain(self.downloads.values())
    }

    fn is_empty(&self) -> bool {
        self.session.is_none()
            && self.settings.is_none()
            && self.visits.is_empty()
            && self.icons.is_empty()
            && self.downloads.is_empty()
    }

    fn clear(&mut self) {
        *self = Pending::default();
    }
}

impl Core {
    /// The thread body: collect records, close the window, write, until told to stop.
    fn run(mut self, rx: &Receiver<Msg>) -> Result<(), StoreError> {
        // When the open window closes. `None` while nothing waits (and, for a debounce too long
        // to add to the clock, for ever: such a writer writes at shutdown only).
        let mut window_end: Option<Instant> = None;
        loop {
            // The clock first, then the channel: a stream of records that never lets the channel
            // run empty must not keep the window open. (`recv_timeout` hands out a queued
            // record before it looks at its time.)
            if window_end.is_some_and(|end| Instant::now() >= end) {
                self.flush();
                // Records kept after a failed write get a window of their own, so two tries
                // are never closer than `debounce` either.
                window_end = self.next_window();
                continue;
            }
            let msg = match window_end {
                None => rx.recv().ok(),
                Some(end) => match rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
                    Ok(msg) => Some(msg),
                    // The window has closed: the check at the top of the loop writes.
                    Err(RecvTimeoutError::Timeout) => continue,
                    Err(RecvTimeoutError::Disconnected) => None,
                },
            };
            match msg {
                Some(Msg::Record(record)) => {
                    self.pending.add(record);
                    if window_end.is_none() {
                        window_end = self.next_window();
                    }
                }
                // Told to stop, or every sender is gone: write what waits and end.
                Some(Msg::Shutdown) | None => {
                    self.flush();
                    break;
                }
            }
        }
        self.first_error.map_or(Ok(()), Err)
    }

    /// The end of a window that opens now, if anything is pending.
    fn next_window(&self) -> Option<Instant> {
        if self.pending.is_empty() {
            None
        } else {
            Instant::now().checked_add(self.debounce)
        }
    }

    /// Writes everything pending in one transaction.
    fn flush(&mut self) {
        if self.pending.is_empty() {
            return;
        }
        let mut wrote = 0_usize;
        let mut refused = Vec::new();
        let pending = &self.pending;
        let result = self.store.write(|tx: &mut ProfileTx| {
            for record in pending.iter() {
                match tx.put(record) {
                    Ok(()) => wrote += 1,
                    // Over 16 MiB: it can never be written, so it is dropped (with its error
                    // noted) and must not hold up the others.
                    Err(e @ StoreError::TooLarge(_)) => refused.push(e),
                    Err(e) => return Err(e),
                }
            }
            Ok(())
        });
        match result {
            Ok(()) => {
                self.pending.clear();
                if wrote > 0 {
                    self.stats.inner.writes.fetch_add(1, Ordering::Relaxed);
                    let wrote = u64::try_from(wrote).unwrap_or(u64::MAX);
                    self.stats.inner.records.fetch_add(wrote, Ordering::Relaxed);
                }
                for e in refused {
                    self.note(e);
                }
            }
            // Kept: the next window tries again.
            Err(e) => self.note(e),
        }
    }

    /// Counts an error and keeps the first one for `shutdown`.
    fn note(&mut self, error: StoreError) {
        self.stats.inner.failed.fetch_add(1, Ordering::Relaxed);
        self.first_error.get_or_insert(error);
    }
}

/// The sending end of a running writer.
pub struct WriterHandle {
    tx: Sender<Msg>,
    join: Option<JoinHandle<Result<(), StoreError>>>,
    stats: WriterStats,
    start_error: Option<StoreError>,
}

impl WriterHandle {
    /// Hands a record to the writer. It returns at once; the write happens when the window
    /// closes. If the thread is gone there is nobody to hand it to and the record is dropped;
    /// `shutdown` says why.
    pub fn submit(&self, record: Persisted<Record>) {
        // `Err` only when the thread is gone, and then there is nobody to give it to.
        let _ = self.tx.send(Msg::Record(record));
    }

    /// The counters of this writer (see `WriterStats`).
    pub fn stats(&self) -> WriterStats {
        self.stats.clone()
    }

    /// Writes everything that is pending now, ends the thread and waits for it, which also
    /// releases the profile's file lock. Returns the first write error the writer met, if any,
    /// whether or not a later try wrote the data.
    pub fn shutdown(mut self) -> Result<(), StoreError> {
        self.finish()
    }

    /// Stops the thread and joins it. Safe to call twice: the second time there is nothing left.
    fn finish(&mut self) -> Result<(), StoreError> {
        let Some(join) = self.join.take() else {
            return self.start_error.take().map_or(Ok(()), Err);
        };
        // If the send fails the thread is already gone; the join says how it ended.
        let _ = self.tx.send(Msg::Shutdown);
        match join.join() {
            Ok(result) => result,
            Err(_) => Err(StoreError::Io("the writer thread panicked".to_owned())),
        }
    }
}

impl Drop for WriterHandle {
    /// A handle dropped without `shutdown` still flushes and joins: pending records are not
    /// lost to a forgotten call. The error, if any, is lost; call `shutdown` to get it.
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::persisted::fixtures::*;
    use crate::tables::{QUARANTINE, VISITS};
    use emblem_domain::Event;
    use emblem_primitives::{Millis, TabId};
    use emblem_testkit::FakeClock;

    fn temp_store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        (dir, store)
    }

    /// Waits until `done` is true, at most 20 s: an upper bound, never the thing under test.
    fn wait_until(mut done: impl FnMut() -> bool) {
        let start = Instant::now();
        while !done() {
            assert!(start.elapsed() < Duration::from_secs(20), "timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn writer_coalesces_sessions() {
        let (dir, store) = temp_store();
        // A debounce of a minute, so no timer can split the burst on a slow machine: the only
        // write is the one `shutdown` makes. (That the timer writes is tested apart.)
        let writer = Writer::spawn(store, Duration::from_secs(60));
        let stats = writer.stats();
        // 100 sessions in a burst.
        for i in 0..100 {
            writer.submit(session_record(&format!("session {i}")));
        }
        writer.shutdown().unwrap();
        // One write, of one record (the last session), not of a hundred.
        assert_eq!((stats.writes(), stats.records()), (1, 1));
        assert_eq!(stats.failed_writes(), 0);
        let store = Store::open(dir.path()).unwrap();
        let doc = store.load_session(&FakeClock::new(0)).unwrap().unwrap();
        assert_eq!(doc.tabs[0].title, "session 99");
    }

    #[test]
    fn settings_coalesce_too_and_the_latest_wins() {
        let (dir, store) = temp_store();
        let writer = Writer::spawn(store, Duration::from_secs(60));
        let stats = writer.stats();
        writer.submit(settings_record(true));
        writer.submit(settings_record(false));
        writer.submit(settings_record(true));
        writer.shutdown().unwrap();
        assert_eq!((stats.writes(), stats.records()), (1, 1));
        let store = Store::open(dir.path()).unwrap();
        assert!(store.load_settings(&FakeClock::new(0)).unwrap().shield);
    }

    #[test]
    fn writer_flushes_on_shutdown() {
        let (dir, store) = temp_store();
        // A debounce of a minute: only the shutdown can have written anything.
        let writer = Writer::spawn(store, Duration::from_secs(60));
        let stats = writer.stats();
        let mut b = Browser::new();
        b.open(1, "https://a.test/", "A", false).unwrap();
        writer.submit(b.open(2, "https://b.test/", "B", false).unwrap());
        writer.submit(b.visit(1, "https://example.com/one", "One", 10).unwrap());
        writer.submit(b.visit(1, "https://example.com/two", "Two", 20).unwrap());
        writer.submit(
            b.visit(1, "https://example.com/one", "One again", 30)
                .unwrap(),
        );
        writer.submit(settings_record(false));
        assert_eq!(stats.writes(), 0);
        writer.shutdown().unwrap();
        // One transaction: the session, the settings and one row for each of the two pages
        // (the second visit of a page replaces the first while it waits).
        assert_eq!((stats.writes(), stats.records()), (1, 4));

        // Everything is on disk, and the thread has let go of the lock.
        let store = Store::open(dir.path()).unwrap();
        let doc = store.load_session(&FakeClock::new(0)).unwrap().unwrap();
        assert_eq!(doc.tabs.len(), 2);
        assert!(!store.load_settings(&FakeClock::new(0)).unwrap().shield);
        // The later visit of a page is what is stored.
        let h = store.load_history(&FakeClock::new(0)).unwrap();
        assert_eq!(h.len(), 2);
        let one = h.get(&url("https://example.com/one")).unwrap();
        assert_eq!(
            (one.count, one.last, one.title.as_str()),
            (2, Millis(30), "One again")
        );
        assert_eq!(h.get(&url("https://example.com/two")).unwrap().count, 1);
    }

    #[test]
    fn shutdown_with_nothing_pending_writes_nothing() {
        let (_dir, store) = temp_store();
        let writer = Writer::spawn(store, Duration::from_millis(10));
        let stats = writer.stats();
        writer.shutdown().unwrap();
        assert_eq!(stats.writes(), 0);
    }

    #[test]
    fn a_record_is_written_when_the_window_closes_without_a_shutdown() {
        let (_dir, store) = temp_store();
        let debounce = Duration::from_millis(150);
        let writer = Writer::spawn(store, debounce);
        let stats = writer.stats();
        let submitted = Instant::now();
        writer.submit(session_record("a"));
        wait_until(|| stats.writes() == 1);
        // The window opens when the record arrives, so the write is at least `debounce` later.
        assert!(submitted.elapsed() >= debounce, "{:?}", submitted.elapsed());
        writer.shutdown().unwrap();
    }

    #[test]
    fn two_writes_are_at_least_one_debounce_apart() {
        let (_dir, store) = temp_store();
        let debounce = Duration::from_millis(400);
        let writer = Writer::spawn(store, debounce);
        let stats = writer.stats();
        writer.submit(session_record("first"));
        wait_until(|| stats.writes() == 1);
        // A record that arrives right after a write waits for its own window.
        let second = Instant::now();
        writer.submit(session_record("second"));
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(stats.writes(), 1, "written inside the interval");
        wait_until(|| stats.writes() == 2);
        assert!(second.elapsed() >= debounce, "{:?}", second.elapsed());
        writer.shutdown().unwrap();
        assert_eq!(stats.writes(), 2);
    }

    #[test]
    fn a_steady_stream_is_still_written_every_window() {
        // Records keep arriving, so a timer that restarts on each record would never fire. The
        // window is fixed from the first record, so a write comes every `debounce`.
        let (_dir, store) = temp_store();
        let debounce = Duration::from_millis(100);
        let writer = Writer::spawn(store, debounce);
        let stats = writer.stats();
        let start = Instant::now();
        while stats.writes() < 2 {
            writer.submit(session_record("again"));
            std::thread::sleep(Duration::from_millis(5));
            assert!(start.elapsed() < Duration::from_secs(20), "timed out");
        }
        writer.shutdown().unwrap();
    }

    #[test]
    fn dropping_the_handle_flushes_like_shutdown() {
        let (dir, store) = temp_store();
        let writer = Writer::spawn(store, Duration::from_secs(60));
        writer.submit(session_record("saved by drop"));
        drop(writer);
        let store = Store::open(dir.path()).unwrap();
        let doc = store.load_session(&FakeClock::new(0)).unwrap().unwrap();
        assert_eq!(doc.tabs[0].title, "saved by drop");
    }

    #[test]
    fn a_write_error_is_reported_by_shutdown_and_never_panics_the_thread() {
        let (dir, store) = temp_store();
        let writer = Writer::spawn(store, Duration::from_millis(20));
        let stats = writer.stats();

        // A session over 16 MiB cannot be written: the write fails.
        let mut b = Browser::new();
        b.open(1, "https://a.test/", "A", false).unwrap();
        let huge = "x".repeat(17 * 1024 * 1024);
        let too_big = b
            .emit(Event::TabTitle {
                id: TabId(1),
                title: huge,
            })
            .unwrap();
        writer.submit(too_big);
        wait_until(|| stats.failed_writes() >= 1);
        assert_eq!(stats.writes(), 0);

        // The thread is alive: a later, smaller session is written (and replaced the failed one).
        writer.submit(session_record("small"));
        wait_until(|| stats.writes() == 1);

        // The first error is still what shutdown says.
        let err = writer.shutdown().unwrap_err();
        assert!(
            matches!(err, StoreError::TooLarge(n) if n > 16 * 1024 * 1024),
            "{err:?}"
        );
        let store = Store::open(dir.path()).unwrap();
        let doc = store.load_session(&FakeClock::new(0)).unwrap().unwrap();
        assert_eq!(doc.tabs[0].title, "small");
    }

    #[test]
    fn pending_visits_are_kept_once_per_page_so_memory_stays_bounded() {
        let (dir, store) = temp_store();
        // The write fails twice, so the visits pile up in the pending set: a thousand visits
        // to three pages are three rows, not a thousand.
        store.fail_writes.store(2, Ordering::Relaxed);
        let writer = Writer::spawn(store, Duration::from_millis(30));
        let stats = writer.stats();
        let mut b = Browser::new();
        b.open(1, "https://a.test/", "A", false).unwrap();
        for i in 0..1_000_u64 {
            let page = format!("https://example.com/{}", i % 3);
            writer.submit(b.visit(1, &page, "P", i).unwrap());
        }
        wait_until(|| stats.writes() == 1);
        assert_eq!(stats.records(), 3);
        let err = writer.shutdown().unwrap_err();
        assert_eq!(err, StoreError::Io("injected failure".to_owned()));
        // The row of each page says how many times it was visited: the last record is the one
        // that was written.
        let store = Store::open(dir.path()).unwrap();
        let h = store.load_history(&FakeClock::new(0)).unwrap();
        assert_eq!(h.len(), 3);
        let total: u32 = h.entries.values().map(|e| e.count).sum();
        assert_eq!(total, 1_000);
    }

    #[test]
    fn a_flood_of_records_cannot_postpone_the_write() {
        // The channel holds 100_000 records and a shutdown before the thread body starts, and
        // the debounce is 1 ms. Draining that takes far longer than a millisecond, and a loop
        // that only checks the clock when the channel is empty would write once, at the end.
        let (_dir, store) = temp_store();
        let (tx, rx) = mpsc::channel();
        let stats = WriterStats::default();
        let core = Core {
            store,
            debounce: Duration::from_millis(1),
            pending: Pending::default(),
            stats: stats.clone(),
            first_error: None,
        };
        let record = session_record("flood");
        for _ in 0..100_000 {
            tx.send(Msg::Record(record.clone())).unwrap();
        }
        tx.send(Msg::Shutdown).unwrap();
        core.run(&rx).unwrap();
        assert!(
            stats.writes() >= 2,
            "the only write was the last one: {}",
            stats.writes()
        );
    }

    #[test]
    fn a_record_that_cannot_be_written_does_not_hold_up_the_others() {
        let (dir, store) = temp_store();
        let writer = Writer::spawn(store, Duration::from_secs(60));
        let stats = writer.stats();
        let mut b = Browser::new();
        b.open(1, "https://a.test/", "A", false).unwrap();
        let too_big = b
            .emit(Event::TabTitle {
                id: TabId(1),
                title: "x".repeat(17 * 1024 * 1024),
            })
            .unwrap();
        writer.submit(too_big);
        writer.submit(visit_record("https://example.com/kept", "Kept", 5));
        writer.submit(settings_record(false));
        let err = writer.shutdown().unwrap_err();
        assert!(matches!(err, StoreError::TooLarge(_)), "{err:?}");
        // The session was refused (and not kept for a retry that could never work); the visit
        // and the settings of the same window were written.
        assert_eq!((stats.writes(), stats.failed_writes()), (1, 1));
        let store = Store::open(dir.path()).unwrap();
        assert_eq!(store.load_session(&FakeClock::new(0)).unwrap(), None);
        assert!(
            store
                .load_history(&FakeClock::new(0))
                .unwrap()
                .get(&url("https://example.com/kept"))
                .is_some()
        );
        assert!(!store.load_settings(&FakeClock::new(0)).unwrap().shield);
        assert!(store.raw_keys(QUARANTINE).is_empty());
        assert_eq!(store.raw_keys(VISITS), ["https://example.com/kept"]);
    }

    #[test]
    fn a_failing_write_is_tried_again_and_the_error_is_kept_for_shutdown() {
        let (dir, store) = temp_store();
        // The disk "fails" the next two writes.
        store.fail_writes.store(2, Ordering::Relaxed);
        let debounce = Duration::from_millis(30);
        let writer = Writer::spawn(store, debounce);
        let stats = writer.stats();
        let start = Instant::now();
        writer.submit(session_record("first"));
        wait_until(|| stats.failed_writes() == 2);
        // A newer session arrives while the old one is still waiting for its retry: it replaces
        // it, and a visit waits with it.
        writer.submit(session_record("newer"));
        writer.submit(visit_record("https://example.com/late", "Late", 1));
        wait_until(|| stats.writes() == 1);
        // Three windows of `debounce`: two failures, then the write.
        assert!(start.elapsed() >= 3 * debounce, "{:?}", start.elapsed());
        let err = writer.shutdown().unwrap_err();
        assert_eq!(err, StoreError::Io("injected failure".to_owned()));
        let store = Store::open(dir.path()).unwrap();
        let doc = store.load_session(&FakeClock::new(0)).unwrap().unwrap();
        assert_eq!(doc.tabs[0].title, "newer");
        assert!(
            store
                .load_history(&FakeClock::new(0))
                .unwrap()
                .get(&url("https://example.com/late"))
                .is_some()
        );
    }

    #[test]
    fn a_failure_at_shutdown_is_reported() {
        let (_dir, store) = temp_store();
        store.fail_writes.store(1, Ordering::Relaxed);
        let writer = Writer::spawn(store, Duration::from_secs(60));
        let stats = writer.stats();
        writer.submit(session_record("lost"));
        // The final write fails: the error comes back and the thread still ends cleanly.
        assert_eq!(
            writer.shutdown().unwrap_err(),
            StoreError::Io("injected failure".to_owned())
        );
        assert_eq!((stats.writes(), stats.failed_writes()), (0, 1));
    }
}
