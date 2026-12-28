//! The debounced writer: one background thread that takes `Persisted<Record>`s and writes them
//! at most once per debounce interval.
//!
//! - It runs on one `std::thread`, fed through a `std::sync::mpsc` channel.
//! - **A session, a settings, a bookmarks, a spaces, a profiles and a vault-never record coalesce**: only the latest of each is kept
//!   while it waits (each is a whole document). **A visit is kept per page**: a visit record holds the page's whole history entry,
//!   so the later record of a page says everything the earlier one did, and the disk gets the
//!   same rows as if each had been written in turn. That bounds what waits (the pages visited,
//!   not the visits made), also while writes keep failing.
//! - The first record after a quiet time opens a window of `debounce`; everything that arrives
//!   in the window is written together, in one transaction, when it closes. So there is never
//!   more than one write per `debounce`, and a record waits at most `debounce`. The engine
//!   passes 1_000 ms (ADR-001 F5: the session is written once a second at most, so a crash
//!   loses at most a second).
//! - **A clear of the history is a message of its own** (`WriterMsg::ClearHistory`, made from
//!   `Record::HistoryCleared`). The writer writes what is pending first, so everything before the
//!   clear is on disk (or dropped, if the write failed: what the clear takes is not kept for a
//!   retry), then deletes the rows (`Store::clear_history`) and compacts the file, on this
//!   thread, which owns the store. Records that come after it are pending again. A clear that
//!   fails is tried again at the start of each window, before any record, until it works.
//! - **A clear of the zoomed sites is one too** (`WriterMsg::ClearZoom`, from
//!   `Record::SiteZoomsCleared`), done the same way (`Store::clear_zoom`). The zoom of one site is an
//!   ordinary record, the latest per site, so ten presses of `⌘+` are one row in one write.
//! - `WriterHandle::shutdown` (and dropping the handle) writes what is pending at once, joins
//!   the thread and reports the first write error.
//! - **The profile's lock lives as long as the handle.** The thread and the handle share the store,
//!   so a thread that could not start or ended early (a panic under a write) does not free the
//!   lock while the app runs on: no second Emblem can open the profile mid-session. Such a writer
//!   is dead: records handed to it are dropped, and `shutdown` reports why, once.
//! - **A failed write never panics the thread.** A record that is over its cap (16 MiB; a bookmarks
//!   document 4 MiB; a download row 64 KiB) can never be written, so it is dropped (the rest of its window is still written). Any other failure
//!   keeps the pending records, and they are tried again in the next window (a newer session or
//!   settings record replaces the old one on the way). The first error is kept and comes back
//!   from `shutdown`.

use std::collections::{BTreeMap, BTreeSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use emblem_domain::IconKey;
use emblem_primitives::Millis;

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
    clears: AtomicU64,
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
    /// was refused for its size, or a clear of the history that failed.
    pub fn failed_writes(&self) -> u64 {
        self.inner.failed.load(Ordering::Relaxed)
    }

    /// How many clears (of the history, of the zoomed sites) the writer has done: rows deleted and the
    /// file compacted.
    pub fn clears(&self) -> u64 {
        self.inner.clears.load(Ordering::Relaxed)
    }
}

/// A read the handle asked the thread to make with the store (`WriterHandle::with_store`).
type Job = Box<dyn FnOnce(&Store) + Send>;

/// What the handle sends to the thread.
enum WriterMsg {
    /// A record to write in the next window.
    Record(Box<Persisted<Record>>),
    /// Clear the history from `since` on, and compact (see the module docs).
    ClearHistory { since: Millis },
    /// Forget every zoomed site, and compact.
    ClearZoom,
    /// Write what is pending, then run the job on the store (see `WriterHandle::with_store`).
    With(Job),
    /// Write what is pending and end.
    Shutdown,
}

/// The writer. `Writer::spawn` is the one way to start it.
pub struct Writer;

impl Writer {
    /// Starts the writer thread. It and the handle share `store`, so the profile's lock is held
    /// until both have let go of it: a thread that could not start, or ended early (a panic), does
    /// not free the lock while the handle lives (the app keeps the handle for the whole session);
    /// `shutdown` joins the thread and drops the handle's share. `debounce` is the longest a record
    /// waits and the least between two writes.
    pub fn spawn(store: Store, debounce: Duration) -> WriterHandle {
        let (tx, rx) = mpsc::channel();
        let stats = WriterStats::default();
        let store = Arc::new(Mutex::new(store));
        let lock = Arc::clone(&store);
        let core = Core {
            store,
            debounce,
            pending: Pending::default(),
            stats: stats.clone(),
            first_error: None,
            owed_clear: None,
            owed_zoom_clear: false,
        };
        let spawned = spawn_thread(move || core.run(&rx));
        let (join, start_error) = match spawned {
            Ok(join) => (Some(join), None),
            // No thread: nothing will be written, and `shutdown` says so. The closure's share of
            // the store is dropped; the handle's keeps the lock.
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
            _lock: lock,
        }
    }
}

/// Starts the writer thread running `body`. Like `std::thread::Builder::spawn`, a failure drops
/// `body` (and what it owns).
fn spawn_thread(
    body: impl FnOnce() -> Result<(), StoreError> + Send + 'static,
) -> std::io::Result<JoinHandle<Result<(), StoreError>>> {
    #[cfg(test)]
    if FAIL_NEXT_SPAWN.with(|f| f.replace(false)) {
        drop(body);
        return Err(std::io::Error::other("injected"));
    }
    std::thread::Builder::new()
        .name("emblem-store-writer".to_owned())
        .spawn(body)
}

#[cfg(test)]
thread_local! {
    /// Test only: the next `Writer::spawn` on this thread acts as if the thread could not start.
    pub(crate) static FAIL_NEXT_SPAWN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// What the writer thread owns.
struct Core {
    /// Shared with the handle, which only holds it (for the lock); the thread is the one user.
    store: Arc<Mutex<Store>>,
    debounce: Duration,
    pending: Pending,
    stats: WriterStats,
    first_error: Option<StoreError>,
    /// A clear of the history that failed, and must be done before anything else is written: the
    /// earliest `since` of those that failed.
    owed_clear: Option<Millis>,
    /// The same for a clear of the zoomed sites.
    owed_zoom_clear: bool,
}

/// The records that wait for the window to close.
#[derive(Default)]
struct Pending {
    /// Only the latest session.
    session: Option<Persisted<Record>>,
    /// Only the latest settings.
    settings: Option<Persisted<Record>>,
    /// Only the latest bookmarks.
    bookmarks: Option<Persisted<Record>>,
    /// Only the latest list of spaces (a whole document, like the session).
    spaces: Option<Persisted<Record>>,
    /// Only the latest list of profiles.
    profiles: Option<Persisted<Record>>,
    /// Only the latest list of the vault's Never sites (P4).
    vault_never: Option<Persisted<Record>>,
    /// The latest record of each page, by `History::key`.
    visits: BTreeMap<String, Persisted<Record>>,
    /// The latest icon of each site, by its key.
    icons: BTreeMap<String, Persisted<Record>>,
    /// The sites whose icon the state dropped for room (`Record::Icon::evicted`) and whose row
    /// has not been deleted yet. Deleted first in a write; a site stored again after that is
    /// taken out of it (its new icon replaces the row).
    icons_dropped: BTreeSet<IconKey>,
    /// The latest record of each download, by its id.
    downloads: BTreeMap<emblem_primitives::DownloadId, Persisted<Record>>,
    /// The downloads whose row the state dropped for room (`Record::Download::evicted`) and which
    /// has not been deleted yet: deleted first in a write, as `icons_dropped`.
    downloads_dropped: BTreeSet<emblem_primitives::DownloadId>,
    /// The latest row of each host of the Curtain.
    curtain: BTreeMap<String, Persisted<Record>>,
    /// The latest zoom of each site.
    zoom: BTreeMap<String, Persisted<Record>>,
}

impl Pending {
    fn add(&mut self, record: Persisted<Record>) {
        match record.get() {
            Record::Session(_) => self.session = Some(record),
            Record::Settings(_) => self.settings = Some(record),
            Record::Bookmarks(_) => self.bookmarks = Some(record),
            Record::Spaces(_) => self.spaces = Some(record),
            Record::Profiles(_) => self.profiles = Some(record),
            Record::VaultNever(_) => self.vault_never = Some(record),
            // A removal and a visit of one page replace each other: the later one is the page's
            // state.
            Record::Visit { key, .. } | Record::VisitRemoved { key } => {
                let key = key.clone();
                self.visits.insert(key, record);
            }
            Record::Icon { site, evicted, .. } => {
                // A dropped site's icon that waits for its write is not written; its row, if it
                // has one, is deleted. (A pending record's own `evicted` is not kept with it:
                // what it dropped is in `icons_dropped` already.)
                for gone in evicted {
                    self.icons.remove(gone.as_str());
                    self.icons_dropped.insert(gone.clone());
                }
                self.icons_dropped.remove(site);
                let key = site.as_str().to_owned();
                self.icons.insert(key, record);
            }
            Record::Download { id, evicted, .. } => {
                // As for icons: a dropped download's record that waits is not written, and its row
                // is deleted if it has one; a download that starts again after that is kept.
                for gone in evicted {
                    self.downloads.remove(gone);
                    self.downloads_dropped.insert(*gone);
                }
                let id = *id;
                self.downloads_dropped.remove(&id);
                self.downloads.insert(id, record);
            }
            Record::CurtainHost { host, .. } => {
                let host = host.clone();
                self.curtain.insert(host, record);
            }
            Record::SiteZoom { host, .. } => {
                let host = host.clone();
                self.zoom.insert(host, record);
            }
            // `WriterHandle::submit` sends a clear as a message of its own, never as a record to
            // wait in a window: it is done in order, at once (`Core::clear`, `Core::clear_zoom`).
            Record::HistoryCleared { .. } | Record::SiteZoomsCleared => {}
        }
    }

    /// Drops what a clear from `since` on takes from the records that wait: the visits of the
    /// pages last visited at or after it, the download rows that name an origin they started in
    /// the range with, and the icons (for everything, all of them; for a range, all that wait: the
    /// pages that are left are in the file, where this cannot see them, and an icon is only a
    /// cache that the next visit fetches again). (They are only still here when their write
    /// failed.)
    fn forget_cleared(&mut self, since: Millis) {
        self.visits.retain(|_, record| match record.get() {
            Record::Visit { entry, .. } => entry.last < since,
            _ => true,
        });
        self.icons.clear();
        if since == Millis(0) {
            self.icons_dropped.clear();
        }
        self.downloads.retain(|_, record| {
            !matches!(record.get(), Record::Download { entry: Some(e), .. }
                if e.from.is_some() && e.at >= since)
        });
    }

    fn iter(&self) -> impl Iterator<Item = &Persisted<Record>> {
        self.session
            .iter()
            .chain(self.settings.iter())
            .chain(self.bookmarks.iter())
            .chain(self.spaces.iter())
            .chain(self.profiles.iter())
            .chain(self.vault_never.iter())
            .chain(self.visits.values())
            .chain(self.icons.values())
            .chain(self.downloads.values())
            .chain(self.curtain.values())
            .chain(self.zoom.values())
    }

    fn is_empty(&self) -> bool {
        self.session.is_none()
            && self.settings.is_none()
            && self.bookmarks.is_none()
            && self.spaces.is_none()
            && self.profiles.is_none()
            && self.vault_never.is_none()
            && self.visits.is_empty()
            && self.icons.is_empty()
            && self.icons_dropped.is_empty()
            && self.downloads.is_empty()
            && self.downloads_dropped.is_empty()
            && self.curtain.is_empty()
            && self.zoom.is_empty()
    }

    fn clear(&mut self) {
        *self = Pending::default();
    }
}

impl Core {
    /// The store. Only this thread uses it, so the lock is never contended; a poisoned one (a panic
    /// in a write, which ends the thread) is never seen again.
    fn store(&self) -> MutexGuard<'_, Store> {
        self.store.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The thread body: collect records, close the window, write, until told to stop.
    fn run(mut self, rx: &Receiver<WriterMsg>) -> Result<(), StoreError> {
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
                Some(WriterMsg::Record(record)) => {
                    self.pending.add(*record);
                    if window_end.is_none() {
                        window_end = self.next_window();
                    }
                }
                Some(WriterMsg::ClearHistory { since }) => {
                    self.clear(since);
                    // What a failed clear or write left waits for a window of its own.
                    window_end = self.next_window();
                }
                Some(WriterMsg::ClearZoom) => {
                    self.clear_zoom();
                    window_end = self.next_window();
                }
                Some(WriterMsg::With(job)) => {
                    // What was handed over before the read is in the file first. A read that
                    // panics ends its own call (its answer never comes) and not this thread: the
                    // lock and the records still waiting are not lost to a bug in the caller's code.
                    self.flush();
                    let _ = catch_unwind(AssertUnwindSafe(|| job(&self.store())));
                    window_end = self.next_window();
                }
                // Told to stop, or every sender is gone: write what waits and end.
                Some(WriterMsg::Shutdown) | None => {
                    self.flush();
                    break;
                }
            }
        }
        self.first_error.map_or(Ok(()), Err)
    }

    /// The end of a window that opens now, if anything is pending.
    fn next_window(&self) -> Option<Instant> {
        if self.pending.is_empty() && self.owed_clear.is_none() && !self.owed_zoom_clear {
            None
        } else {
            Instant::now().checked_add(self.debounce)
        }
    }

    /// Clears the history from `since` on, in order: what is pending is written first; then the
    /// rows go and the file is compacted. A failure is counted, and the clear is tried again
    /// (`owed_clear`) before anything else is written.
    fn clear(&mut self, since: Millis) {
        self.flush();
        // Whatever is still pending is from before the clear (its write failed): what the clear
        // takes must not come back with a retry.
        self.pending.forget_cleared(since);
        let since = self.owed_clear.map_or(since, |owed| owed.min(since));
        self.owed_clear = Some(since);
        self.try_owed_clears();
    }

    /// Forgets every zoomed site, in order, as `clear` does the history.
    fn clear_zoom(&mut self) {
        self.flush();
        // Still pending only when its write failed: it must not come back with a retry.
        self.pending.zoom.clear();
        self.owed_zoom_clear = true;
        self.try_owed_clears();
    }

    /// Does the clears that are owed, if any. Did they work (or was none owed)?
    fn try_owed_clears(&mut self) -> bool {
        if let Some(since) = self.owed_clear {
            let cleared = self.store().clear_history(since);
            if !self.cleared(cleared) {
                return false;
            }
            self.owed_clear = None;
        }
        if self.owed_zoom_clear {
            let cleared = self.store().clear_zoom();
            if !self.cleared(cleared) {
                return false;
            }
            self.owed_zoom_clear = false;
        }
        true
    }

    /// Counts a clear that was done, or its error. Was it done?
    fn cleared(&mut self, result: Result<(), StoreError>) -> bool {
        match result {
            Ok(()) => {
                self.stats.inner.clears.fetch_add(1, Ordering::Relaxed);
                true
            }
            Err(e) => {
                self.note(e);
                false
            }
        }
    }

    /// Writes everything pending in one transaction.
    fn flush(&mut self) {
        // A clear that failed comes first: nothing is written past it until it is done.
        if !self.try_owed_clears() || self.pending.is_empty() {
            return;
        }
        let mut wrote = 0_usize;
        let mut refused = Vec::new();
        let pending = &self.pending;
        let result = self.store().write(|tx: &mut ProfileTx| {
            // The rows of the icons dropped for room go before the icons that replace them.
            tx.remove_icons(&pending.icons_dropped)?;
            tx.remove_downloads(&pending.downloads_dropped)?;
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
    tx: Sender<WriterMsg>,
    join: Option<JoinHandle<Result<(), StoreError>>>,
    stats: WriterStats,
    start_error: Option<StoreError>,
    /// The handle's share of the store: it holds the profile's lock for as long as the handle
    /// lives, whatever became of the thread.
    _lock: Arc<Mutex<Store>>,
}

impl WriterHandle {
    /// Hands a record to the writer. It returns at once; the write happens when the window
    /// closes. If the thread is gone there is nobody to hand it to and the record is dropped;
    /// `shutdown` says why.
    pub fn submit(&self, record: Persisted<Record>) {
        let msg = match record.get() {
            // A clear is not coalesced with the records around it: it is done in order.
            Record::HistoryCleared { since } => WriterMsg::ClearHistory { since: *since },
            Record::SiteZoomsCleared => WriterMsg::ClearZoom,
            _ => WriterMsg::Record(Box::new(record)),
        };
        // `Err` only when the thread is gone, and then there is nobody to give it to.
        let _ = self.tx.send(msg);
    }

    /// Runs `f` on the store this writer owns, on the writer's thread, and waits for its answer.
    /// What was handed to the writer before the call is written first (the window is not waited
    /// out), so `f` reads what the app has done up to now. It is how a profile whose file is open
    /// for the whole run (Personal's: the world's) is read again after the person came back to it,
    /// while the lock stays with the writer.
    ///
    /// `Err(StoreError::Io)` when the thread is gone (it ended, or could not start) or `f` panicked:
    /// `f` is the caller's code, and a panic in it is caught on the thread, which goes on writing.
    pub fn with_store<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Store) -> T + Send + 'static,
    ) -> Result<T, StoreError> {
        let (answer_tx, answer_rx) = mpsc::channel();
        let job: Job = Box::new(move |store: &Store| {
            // `Err` only when the caller stopped waiting, and then nobody wants it.
            let _ = answer_tx.send(f(store));
        });
        let gone = || StoreError::Io("the writer cannot read: its thread is gone".to_owned());
        self.tx.send(WriterMsg::With(job)).map_err(|_| gone())?;
        // The job holds the only sender: if it was dropped unrun or panicked, this ends.
        answer_rx.recv().map_err(|_| gone())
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
        let _ = self.tx.send(WriterMsg::Shutdown);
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

    /// Task 17 (store writer failure): a writer thread that ends early (here: a write that panics)
    /// must not free the profile's lock while the process runs on, or a second Emblem could open
    /// the same profile mid-session. The lock goes with the handle; records after that are dropped
    /// (the existing rule for a dead writer) and `shutdown` reports the failure once.
    #[test]
    fn a_writer_thread_that_ends_early_keeps_the_lock_until_the_handle_goes() {
        let (dir, store) = temp_store();
        store
            .panic_writes
            .store(true, std::sync::atomic::Ordering::Relaxed);
        let writer = Writer::spawn(store, Duration::from_millis(1));
        writer.submit(session_record("lost"));
        wait_until(|| writer.join.as_ref().is_some_and(JoinHandle::is_finished));
        assert_eq!(
            Store::open(dir.path()).unwrap_err(),
            StoreError::Locked,
            "the lock was freed while the handle lives"
        );
        writer.submit(session_record("dropped"));
        assert_eq!(
            writer.shutdown().unwrap_err(),
            StoreError::Io("the writer thread panicked".to_owned())
        );
        // Shut down: the lock is free, and nothing was written.
        let store = Store::open(dir.path()).unwrap();
        assert_eq!(store.load_session(&FakeClock::new(0)).unwrap(), None);
    }

    /// The same when the thread could not start at all: the lock is held by the handle.
    #[test]
    fn a_writer_thread_that_cannot_start_keeps_the_lock_until_the_handle_goes() {
        let (dir, store) = temp_store();
        FAIL_NEXT_SPAWN.with(|f| f.set(true));
        let writer = Writer::spawn(store, Duration::from_millis(1));
        assert!(writer.join.is_none(), "the injected failure was used");
        writer.submit(session_record("dropped"));
        assert_eq!(
            Store::open(dir.path()).unwrap_err(),
            StoreError::Locked,
            "the lock was freed while the handle lives"
        );
        assert!(matches!(writer.shutdown(), Err(StoreError::Io(m)) if m.contains("did not start")));
        assert!(Store::open(dir.path()).is_ok());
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
    fn bookmarks_coalesce_as_a_whole_document_and_the_latest_wins() {
        let (dir, store) = temp_store();
        let writer = Writer::spawn(store, Duration::from_secs(60));
        let stats = writer.stats();
        for title in ["one", "two", "three"] {
            writer.submit(bookmarks_record(title));
        }
        // Bookmarks wait next to the session and the settings, each once.
        writer.submit(session_record("s"));
        writer.submit(settings_record(true));
        writer.shutdown().unwrap();
        assert_eq!((stats.writes(), stats.records()), (1, 3));
        assert_eq!(stats.failed_writes(), 0);
        let store = Store::open(dir.path()).unwrap();
        let tree = store.load_bookmarks(&FakeClock::new(0)).unwrap();
        let titles: Vec<&str> = tree.links().map(|(_, t, _)| t).collect();
        assert_eq!(titles, ["three"]);
    }

    #[test]
    fn a_bookmarks_record_over_the_cap_is_dropped_and_the_others_are_still_written() {
        let (dir, store) = temp_store();
        let writer = Writer::spawn(store, Duration::from_secs(60));
        let stats = writer.stats();
        let mut tree = emblem_domain::BookmarkTree::new();
        let mut n = 0_usize;
        while tree.encoded_len() <= crate::quarantine::MAX_BOOKMARKS_BYTES {
            let page = format!("https://big.example/{n}/{}", "p".repeat(1_900));
            tree.add(
                emblem_domain::BookmarkTree::BAR,
                &"t".repeat(300),
                &emblem_primitives::SiteUrl::parse(&page).unwrap(),
            )
            .unwrap();
            n += 1;
        }
        let mut b = Browser::new();
        writer.submit(b.emit(Event::BookmarksChanged(Box::new(tree))).unwrap());
        writer.submit(session_record("still written"));
        writer.shutdown().unwrap_err();
        assert_eq!(stats.failed_writes(), 1);
        let store = Store::open(dir.path()).unwrap();
        assert_eq!(
            store
                .load_session(&FakeClock::new(0))
                .unwrap()
                .unwrap()
                .tabs[0]
                .title,
            "still written"
        );
        assert!(store.load_bookmarks(&FakeClock::new(0)).unwrap().is_empty());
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

    /// P5: the app reads a profile back through the writer that owns its file (Personal's is the
    /// world's, open for the whole run), and what was handed to the writer before the read is in the
    /// file first: the read runs on the writer's thread, after a flush.
    #[test]
    fn a_read_through_the_writer_sees_everything_handed_to_it_before() {
        let (_dir, store) = temp_store();
        // A debounce of a minute: only the read can have made the writer write.
        let writer = Writer::spawn(store, Duration::from_secs(60));
        let stats = writer.stats();
        let mut b = Browser::new();
        writer.submit(b.open(1, "https://a.test/", "A", false).unwrap());
        writer.submit(b.open(2, "https://b.test/", "B", false).unwrap());
        assert_eq!(stats.writes(), 0);
        let tabs = writer
            .with_store(|store| {
                store
                    .load_session(&FakeClock::new(0))
                    .map(|doc| doc.map_or(0, |d| d.tabs.len()))
            })
            .unwrap()
            .unwrap();
        assert_eq!(tabs, 2);
        assert_eq!(stats.writes(), 1);
        // The writer goes on: a later record is written, and the read left the window shut.
        writer.submit(b.open(3, "https://c.test/", "C", false).unwrap());
        writer.shutdown().unwrap();
    }

    #[test]
    fn a_read_through_a_writer_that_is_gone_says_so_and_one_that_panics_does_not_stop_the_writer() {
        let (dir, store) = temp_store();
        let writer = Writer::spawn(store, Duration::from_millis(1));
        // A read that panics is an error to its caller; the thread and the lock live on.
        let failed = writer.with_store(|_| -> u32 { std::panic::resume_unwind(Box::new("read")) });
        assert!(matches!(failed, Err(StoreError::Io(_))), "{failed:?}");
        assert_eq!(writer.with_store(|_| 7).unwrap(), 7);
        let mut b = Browser::new();
        writer.submit(b.open(1, "https://a.test/", "A", false).unwrap());
        writer.shutdown().unwrap();
        let store = Store::open(dir.path()).unwrap();
        assert_eq!(
            store
                .load_session(&FakeClock::new(0))
                .unwrap()
                .unwrap()
                .tabs
                .len(),
            1
        );

        // A writer whose thread could not start has nobody to read for it.
        FAIL_NEXT_SPAWN.with(|f| f.set(true));
        let dead = Writer::spawn(
            Store::open(tempfile::tempdir().unwrap().path()).unwrap(),
            Duration::from_millis(1),
        );
        assert!(matches!(dead.with_store(|_| 1), Err(StoreError::Io(_))));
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
            store: Arc::new(Mutex::new(store)),
            debounce: Duration::from_millis(1),
            pending: Pending::default(),
            stats: stats.clone(),
            first_error: None,
            owed_clear: None,
            owed_zoom_clear: false,
        };
        let record = session_record("flood");
        for _ in 0..100_000 {
            tx.send(WriterMsg::Record(Box::new(record.clone())))
                .unwrap();
        }
        tx.send(WriterMsg::Shutdown).unwrap();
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
    // ---- Clear History (P3 Task 6) -------------------------------------------------------------

    use crate::tables::{DOWNLOADS, ICONS};
    use emblem_domain::{DownloadEntry, DownloadState, IconKey};
    use emblem_primitives::DownloadId;
    use emblem_testkit::png_1x1;

    fn file_of(dir: &std::path::Path) -> std::path::PathBuf {
        dir.join(crate::tables::FILE_NAME)
    }

    fn contains(haystack: &[u8], needle: &str) -> bool {
        haystack
            .windows(needle.len())
            .any(|w| w == needle.as_bytes())
    }

    fn cleared(b: &mut Browser, since: u64, at: u64) -> Persisted<Record> {
        b.emit(Event::HistoryCleared {
            since: Millis(since),
            at: Millis(at),
        })
        .unwrap()
    }

    #[test]
    fn remove_one_row_persists() {
        let (dir, store) = temp_store();
        let writer = Writer::spawn(store, Duration::from_secs(60));
        let mut b = Browser::new();
        b.open(1, "https://a.test/", "A", false).unwrap();
        writer.submit(b.visit(1, "https://example.com/one", "One", 10).unwrap());
        writer.submit(b.visit(1, "https://example.com/two", "Two", 20).unwrap());
        writer.submit(
            b.emit(Event::HistoryRemoved {
                key: "https://example.com/one".to_owned(),
            })
            .unwrap(),
        );
        // A page that is removed and then visited again is there: the records apply in order.
        writer.submit(
            b.visit(1, "https://example.com/three", "Three", 30)
                .unwrap(),
        );
        writer.submit(
            b.emit(Event::HistoryRemoved {
                key: "https://example.com/three".to_owned(),
            })
            .unwrap(),
        );
        writer.submit(
            b.visit(1, "https://example.com/three", "Three again", 40)
                .unwrap(),
        );
        writer.shutdown().unwrap();

        let store = Store::open(dir.path()).unwrap();
        assert_eq!(
            store.raw_keys(VISITS),
            ["https://example.com/three", "https://example.com/two"]
        );
        let h = store.load_history(&FakeClock::new(0)).unwrap();
        let three = h.get(&url("https://example.com/three")).unwrap();
        assert_eq!((three.count, three.title.as_str()), (1, "Three again"));
        // A removal is one row, written once: the earlier visit and the removal of a page that
        // was never written leave nothing behind.
        assert!(store.raw_get(VISITS, "https://example.com/one").is_none());
    }

    #[test]
    fn a_clear_applies_in_order_with_the_visits_around_it() {
        let (dir, store) = temp_store();
        // A minute's debounce: every record below is still pending when the clear arrives.
        let writer = Writer::spawn(store, Duration::from_secs(60));
        let mut b = Browser::new();
        b.open(1, "https://a.test/", "A", false).unwrap();
        writer.submit(b.visit(1, "https://example.com/old", "Old", 100).unwrap());
        writer.submit(
            b.visit(1, "https://example.com/older", "Older", 10)
                .unwrap(),
        );
        writer.submit(cleared(&mut b, 50, 500));
        writer.submit(b.visit(1, "https://example.com/new", "New", 600).unwrap());
        writer.shutdown().unwrap();
        let store = Store::open(dir.path()).unwrap();
        // The visit before the clear and in its range went; the older one stayed; the one after
        // the clear is there.
        assert_eq!(
            store.raw_keys(VISITS),
            ["https://example.com/new", "https://example.com/older"]
        );
    }

    #[test]
    fn clear_compacts_and_drops_quarantine() {
        let (dir, store) = temp_store();
        // Set aside at 100 and at 5_000: the clear of everything since 4_000 takes the second.
        store.raw_put(
            QUARANTINE,
            "visit.oversized-100",
            b"https://q-old-marker.test/",
        );
        store.raw_put(
            QUARANTINE,
            "visit.oversized-5000",
            b"https://q-new-marker.test/",
        );
        store.raw_put(
            QUARANTINE,
            "session.unreadable-5000",
            br#"{"tabs":[{"url":"https://q-session-marker.test/"}]}"#,
        );
        store.raw_put(
            QUARANTINE,
            "download.oversized-5000-2",
            b"https://q-download-marker.test/f.bin",
        );
        // Rows of other tables: not history, so not for a clear to take.
        // An icon is a picture of a site that was visited: it goes with everything, not with a
        // range. A settings row is not history: it stays.
        store.raw_put(
            QUARANTINE,
            "icon.oversized-5000",
            b"\x89PNG q-icon-marker.test",
        );
        store.raw_put(QUARANTINE, "settings.unreadable-5000", b"q-settings-marker");
        let writer = Writer::spawn(store, Duration::from_secs(60));
        let mut b = Browser::new();
        b.open(1, "https://a.test/", "A", false).unwrap();
        // 1_000 old pages and 1_000 new ones, with titles long enough to give the file some size.
        let title = "t".repeat(280);
        for i in 0..1_000_u64 {
            let old = format!("https://big.example/old-{i}");
            writer.submit(b.visit(1, &old, &title, 1 + i).unwrap());
            let new = format!("https://big.example/new-{i}");
            writer.submit(b.visit(1, &new, &title, 10_000 + i).unwrap());
        }
        writer.shutdown().unwrap();
        let before = std::fs::metadata(file_of(dir.path())).unwrap().len();
        assert!(before > 500_000, "{before}");
        // The scan below means something only if the file held every marker first.
        let held = std::fs::read(file_of(dir.path())).unwrap();
        for marker in [
            "q-old-marker",
            "q-new-marker",
            "q-session-marker",
            "q-download-marker",
            "q-icon-marker",
            "q-settings-marker",
            "big.example",
        ] {
            assert!(contains(&held, marker), "{marker} was never in the file");
        }

        // Part of the history: the new pages and the quarantine rows set aside since.
        let store = Store::open(dir.path()).unwrap();
        let writer = Writer::spawn(store, Duration::from_secs(60));
        writer.submit(cleared(&mut b, 4_000, 20_000));
        writer.shutdown().unwrap();
        let store = Store::open(dir.path()).unwrap();
        assert_eq!(store.raw_keys(VISITS).len(), 1_000);
        assert_eq!(
            store.raw_keys(QUARANTINE),
            [
                "icon.oversized-5000",
                "settings.unreadable-5000",
                "visit.oversized-100"
            ]
        );

        // All of it: the rest of the history rows, and the quarantine rows that held addresses or
        // images of sites.
        let writer = Writer::spawn(store, Duration::from_secs(60));
        let stats = writer.stats();
        writer.submit(cleared(&mut b, 0, 30_000));
        wait_until(|| stats.clears() == 1);
        // The writer's own thread has compacted the file by now (it still holds it open): the
        // file gave its pages back, and nothing of the pages or of the quarantined addresses is
        // left in it.
        let after = std::fs::metadata(file_of(dir.path())).unwrap().len();
        assert!(after < before / 4, "before {before}, after {after}");
        assert_eq!(stats.failed_writes(), 0);
        // On Windows `redb`'s `LockFileEx` is a mandatory byte-range lock, so a second handle
        // cannot read the file while the writer still holds it open; shutdown does no compaction
        // (nothing is pending), so reading after it checks the same compacted bytes on every OS.
        writer.shutdown().unwrap();
        let bytes = std::fs::read(file_of(dir.path())).unwrap();
        for marker in [
            "q-old-marker",
            "q-new-marker",
            "q-session-marker",
            "q-download-marker",
            "q-icon-marker",
            "big.example",
        ] {
            assert!(!contains(&bytes, marker), "{marker} is still in the file");
        }
        // What is not history is still there (so the scan does not pass by finding nothing).
        assert!(contains(&bytes, "q-settings-marker"));
        let store = Store::open(dir.path()).unwrap();
        assert!(store.raw_keys(VISITS).is_empty());
        assert_eq!(store.raw_keys(QUARANTINE), ["settings.unreadable-5000"]);
    }

    /// The record of an icon for `page` that the state dropped `dropped` for (the state's own
    /// limits are far above what a test stores, so the list is set by hand).
    fn icon_dropping(b: &mut Browser, page: &str, dropped: &[&str]) -> Persisted<Record> {
        let event = Event::IconStored {
            tab: emblem_primitives::TabId(1),
            key: IconKey::of(&url(page)).unwrap(),
            png: png_1x1().unwrap(),
            at: Millis(5),
        };
        b.state.apply(&event);
        b.state.icons_dropped = dropped
            .iter()
            .map(|site| IconKey::of(&url(site)).unwrap())
            .collect();
        Persisted::from_event(&event, &b.state).unwrap()
    }

    fn icon_key(page: &str) -> String {
        IconKey::of(&url(page)).unwrap().as_str().to_owned()
    }

    #[test]
    fn the_icons_a_record_dropped_for_room_are_deleted_by_the_write_that_stores_it() {
        let (dir, store) = temp_store();
        let mut b = Browser::new();
        b.open(1, "https://a.test/", "A", false).unwrap();
        let writer = Writer::spawn(store, Duration::ZERO);
        writer.submit(icon_dropping(&mut b, "https://one.test/", &[]));
        writer.submit(icon_dropping(&mut b, "https://two.test/", &[]));
        writer.shutdown().unwrap();
        let store = Store::open(dir.path()).unwrap();
        assert_eq!(
            store.raw_keys(ICONS),
            [icon_key("https://one.test/"), icon_key("https://two.test/")]
        );
        // The next icon drops `one`: its row goes in the write of the new one.
        let writer = Writer::spawn(store, Duration::ZERO);
        writer.submit(icon_dropping(
            &mut b,
            "https://three.test/",
            &["https://one.test/"],
        ));
        writer.shutdown().unwrap();
        let store = Store::open(dir.path()).unwrap();
        assert_eq!(
            store.raw_keys(ICONS),
            [
                icon_key("https://three.test/"),
                icon_key("https://two.test/")
            ]
        );
    }

    #[test]
    fn an_icon_dropped_while_it_waits_for_its_write_is_never_written() {
        let (dir, store) = temp_store();
        let mut b = Browser::new();
        b.open(1, "https://a.test/", "A", false).unwrap();
        // Everything below is in one window.
        let writer = Writer::spawn(store, Duration::from_secs(60));
        writer.submit(icon_dropping(&mut b, "https://one.test/", &[]));
        writer.submit(icon_dropping(
            &mut b,
            "https://two.test/",
            &["https://one.test/"],
        ));
        // A chain: `two` is dropped in its turn, and what `two`'s record dropped is still dropped.
        writer.submit(icon_dropping(
            &mut b,
            "https://three.test/",
            &["https://two.test/"],
        ));
        writer.shutdown().unwrap();
        let store = Store::open(dir.path()).unwrap();
        assert_eq!(store.raw_keys(ICONS), [icon_key("https://three.test/")]);
    }

    #[test]
    fn a_site_stored_again_after_its_icon_was_dropped_has_its_row() {
        let (dir, store) = temp_store();
        let mut b = Browser::new();
        b.open(1, "https://a.test/", "A", false).unwrap();
        let writer = Writer::spawn(store, Duration::ZERO);
        writer.submit(icon_dropping(&mut b, "https://a-site.test/", &[]));
        writer.shutdown().unwrap();
        let store = Store::open(dir.path()).unwrap();
        // One window: `z` drops `a-site`, then `a-site` is fetched again. (The rows are written
        // in key order, `a-site` before `z`: the drop must not take the new row.)
        let writer = Writer::spawn(store, Duration::from_secs(60));
        writer.submit(icon_dropping(
            &mut b,
            "https://z-site.test/",
            &["https://a-site.test/"],
        ));
        writer.submit(icon_dropping(&mut b, "https://a-site.test/", &[]));
        writer.shutdown().unwrap();
        let store = Store::open(dir.path()).unwrap();
        assert_eq!(
            store.raw_keys(ICONS),
            [
                icon_key("https://a-site.test/"),
                icon_key("https://z-site.test/")
            ]
        );
    }

    /// The record of a download `id` that started, which the state dropped `dropped` for (the
    /// state's own cap is far above what a test starts, so the list is set by hand).
    fn download_dropping(b: &mut Browser, id: u64, dropped: &[u64]) -> Persisted<Record> {
        let event = Event::DownloadStarted {
            tab: emblem_primitives::TabId(1),
            id: DownloadId(id),
            entry: DownloadEntry {
                name: format!("f{id}.bin"),
                from: None,
                path: format!("/d/f{id}.bin"),
                at: Millis(id),
                state: DownloadState::Finished,
                done: 1,
                total: Some(1),
                private: false,
                no_pause: false,
                held: None,
            },
        };
        b.state.apply(&event);
        b.state.downloads_dropped = dropped.iter().map(|n| DownloadId(*n)).collect();
        Persisted::from_event(&event, &b.state).unwrap()
    }

    fn download_keys(store: &Store) -> Vec<String> {
        store.raw_keys(DOWNLOADS)
    }

    fn key_of(id: u64) -> String {
        crate::tables::download_key(DownloadId(id))
    }

    #[test]
    fn the_downloads_a_record_dropped_for_room_are_deleted_by_the_write_that_stores_it() {
        let (dir, store) = temp_store();
        let mut b = Browser::new();
        b.open(1, "https://a.test/", "A", false).unwrap();
        let writer = Writer::spawn(store, Duration::ZERO);
        writer.submit(download_dropping(&mut b, 1, &[]));
        writer.submit(download_dropping(&mut b, 2, &[]));
        writer.shutdown().unwrap();
        let store = Store::open(dir.path()).unwrap();
        assert_eq!(download_keys(&store), [key_of(1), key_of(2)]);
        // Download 3 drops download 1: its row goes in the write of the new one.
        let writer = Writer::spawn(store, Duration::ZERO);
        writer.submit(download_dropping(&mut b, 3, &[1]));
        writer.shutdown().unwrap();
        let store = Store::open(dir.path()).unwrap();
        assert_eq!(download_keys(&store), [key_of(2), key_of(3)]);
    }

    #[test]
    fn a_download_dropped_while_its_row_waits_for_its_write_is_never_written() {
        let (dir, store) = temp_store();
        let mut b = Browser::new();
        b.open(1, "https://a.test/", "A", false).unwrap();
        // One window: 1, then 2 dropping 1, then 3 dropping 2 (a chain), then 1 again.
        let writer = Writer::spawn(store, Duration::from_secs(60));
        writer.submit(download_dropping(&mut b, 1, &[]));
        writer.submit(download_dropping(&mut b, 2, &[1]));
        writer.submit(download_dropping(&mut b, 3, &[2]));
        writer.shutdown().unwrap();
        let store = Store::open(dir.path()).unwrap();
        assert_eq!(download_keys(&store), [key_of(3)]);
    }

    #[test]
    fn a_download_row_that_was_dropped_and_started_again_is_kept() {
        let (dir, store) = temp_store();
        let mut b = Browser::new();
        b.open(1, "https://a.test/", "A", false).unwrap();
        let writer = Writer::spawn(store, Duration::ZERO);
        writer.submit(download_dropping(&mut b, 1, &[]));
        writer.shutdown().unwrap();
        let store = Store::open(dir.path()).unwrap();
        // One window: 9 drops 1, then 1 is written again (the rows are written in key order, 1
        // before 9: the drop must not take the new row).
        let writer = Writer::spawn(store, Duration::from_secs(60));
        writer.submit(download_dropping(&mut b, 9, &[1]));
        b.state.downloads.entries.remove(&DownloadId(1));
        writer.submit(download_dropping(&mut b, 1, &[]));
        writer.shutdown().unwrap();
        let store = Store::open(dir.path()).unwrap();
        assert_eq!(download_keys(&store), [key_of(1), key_of(9)]);
    }

    #[test]
    fn a_clear_drops_the_icons_of_sites_with_no_page_left() {
        let (dir, store) = temp_store();
        let writer = Writer::spawn(store, Duration::from_secs(60));
        let mut b = Browser::new();
        b.open(1, "https://a.test/", "A", false).unwrap();
        let icon = |b: &mut Browser, page: &str| {
            b.emit(Event::IconStored {
                tab: emblem_primitives::TabId(1),
                key: IconKey::of(&url(page)).unwrap(),
                png: png_1x1().unwrap(),
                at: Millis(5),
            })
            .unwrap()
        };
        writer.submit(b.visit(1, "https://one.test/page", "One", 10).unwrap());
        writer.submit(b.visit(1, "https://two.test/page", "Two", 20).unwrap());
        writer.submit(icon(&mut b, "https://one.test/"));
        writer.submit(icon(&mut b, "https://two.test/"));
        writer.shutdown().unwrap();
        let one = IconKey::of(&url("https://one.test/")).unwrap();

        // Part of the history: the page of `two` went (visited at 20, since 15), and with it the
        // only page of its site: its icon goes; the icon of `one`, whose page is left, stays.
        let store = Store::open(dir.path()).unwrap();
        let writer = Writer::spawn(store, Duration::from_secs(60));
        writer.submit(cleared(&mut b, 15, 100));
        writer.shutdown().unwrap();
        let store = Store::open(dir.path()).unwrap();
        assert_eq!(store.raw_keys(VISITS), ["https://one.test/page"]);
        assert_eq!(store.raw_keys(ICONS), [one.as_str()]);

        // All of it: no page of either site is left, so no icon is.
        let writer = Writer::spawn(store, Duration::from_secs(60));
        writer.submit(cleared(&mut b, 0, 200));
        writer.shutdown().unwrap();
        let store = Store::open(dir.path()).unwrap();
        assert!(store.raw_keys(VISITS).is_empty());
        assert!(store.raw_keys(ICONS).is_empty());
    }

    #[test]
    fn clear_all_forgets_where_downloads_came_from() {
        let (dir, store) = temp_store();
        let writer = Writer::spawn(store, Duration::from_secs(60));
        let mut b = Browser::new();
        b.open(1, "https://a.test/", "A", false).unwrap();
        let entry = DownloadEntry {
            name: "f.bin".to_owned(),
            from: Some(url("https://dl-marker.test/f.bin")),
            path: "/Downloads/f.bin".to_owned(),
            at: Millis(5),
            state: DownloadState::Finished,
            done: 10,
            total: Some(10),
            private: false,
            no_pause: false,
            held: None,
        };
        writer.submit(
            b.emit(Event::DownloadStarted {
                tab: emblem_primitives::TabId(1),
                id: DownloadId(1),
                entry,
            })
            .unwrap(),
        );
        writer.shutdown().unwrap();
        let from_of = |dir: &std::path::Path| {
            let store = Store::open(dir).unwrap();
            let rows = store.load_downloads(&FakeClock::new(0)).unwrap();
            rows.get(&DownloadId(1))
                .map(|e| (e.from.clone(), e.name.clone()))
        };
        assert_eq!(
            from_of(dir.path()),
            Some((
                Some(url("https://dl-marker.test/f.bin")),
                "f.bin".to_owned()
            ))
        );

        // Part of the history leaves the row alone.
        let writer = Writer::spawn(Store::open(dir.path()).unwrap(), Duration::from_secs(60));
        writer.submit(cleared(&mut b, 1_000, 2_000));
        writer.shutdown().unwrap();
        assert!(from_of(dir.path()).is_some_and(|(from, _)| from.is_some()));

        // All of it takes the address; the row, the name and the file stay.
        let writer = Writer::spawn(Store::open(dir.path()).unwrap(), Duration::from_secs(60));
        writer.submit(cleared(&mut b, 0, 3_000));
        writer.shutdown().unwrap();
        assert_eq!(from_of(dir.path()), Some((None, "f.bin".to_owned())));
        let store = Store::open(dir.path()).unwrap();
        assert_eq!(store.raw_keys(DOWNLOADS).len(), 1);
        drop(store);
        let bytes = std::fs::read(file_of(dir.path())).unwrap();
        assert!(!contains(&bytes, "dl-marker"));
    }

    #[test]
    fn a_failed_clear_is_tried_again_before_anything_else_and_nothing_cleared_comes_back() {
        let (dir, store) = temp_store();
        let mut b = Browser::new();
        b.open(1, "https://a.test/", "A", false).unwrap();
        // A page that is on disk already.
        let writer = Writer::spawn(store, Duration::from_secs(60));
        writer.submit(
            b.visit(1, "https://example.com/on-disk", "On disk", 100)
                .unwrap(),
        );
        writer.shutdown().unwrap();

        // The disk fails twice: the write of what waits, and the clear itself.
        let store = Store::open(dir.path()).unwrap();
        store.fail_writes.store(2, Ordering::Relaxed);
        let writer = Writer::spawn(store, Duration::from_millis(30));
        let stats = writer.stats();
        writer.submit(
            b.visit(1, "https://example.com/waiting", "Waiting", 150)
                .unwrap(),
        );
        writer.submit(cleared(&mut b, 50, 400));
        // A page visited after the clear.
        writer.submit(
            b.visit(1, "https://example.com/after", "After", 500)
                .unwrap(),
        );
        wait_until(|| stats.clears() == 1);
        let err = writer.shutdown().unwrap_err();
        assert_eq!(err, StoreError::Io("injected failure".to_owned()));
        assert_eq!(stats.failed_writes(), 2);
        // The clear was done (the second window), before the page after it was written, and the
        // page that waited when the disk failed did not come back with the retry.
        let store = Store::open(dir.path()).unwrap();
        assert_eq!(store.raw_keys(VISITS), ["https://example.com/after"]);
    }

    /// Tab 1 (`Browser::open`) zooms `host`.
    fn zoomed(b: &mut Browser, host: &str, permille: u16, at: u64) -> Persisted<Record> {
        b.emit(Event::SiteZoomed {
            tab: TabId(1),
            host: host.to_owned(),
            permille,
            at: Millis(at),
        })
        .unwrap()
    }

    /// A held `⌘+` is one row in one write: the writer keeps the latest level of each site.
    #[test]
    fn zooming_in_steps_is_one_row_in_one_write() {
        let (dir, store) = temp_store();
        let writer = Writer::spawn(store, Duration::from_secs(60));
        let stats = writer.stats();
        let mut b = Browser::new();
        b.open(1, "https://a.test/", "A", false).unwrap();
        for step in 1..=20 {
            writer.submit(zoomed(&mut b, "a.test", 1000 + step * 10, u64::from(step)));
        }
        writer.shutdown().unwrap();
        assert_eq!((stats.writes(), stats.records()), (1, 1));
        let store = Store::open(dir.path()).unwrap();
        assert_eq!(store.load_zoom().unwrap(), b.state.zoom);
        assert_eq!(b.state.zoom.of_site("a.test"), 1200);
    }

    #[test]
    fn clearing_the_zoomed_sites_is_done_in_order_and_leaves_no_name_in_the_file() {
        let (dir, store) = temp_store();
        let mut b = Browser::new();
        b.open(1, "https://a.test/", "A", false).unwrap();
        let writer = Writer::spawn(store, Duration::from_secs(60));
        // Enough of them for many pages of the file: the later writes would go over a few by chance.
        let long = "x".repeat(200);
        for n in 0..400 {
            let host = format!("zoom-marker-{n}.{long}.test");
            writer.submit(zoomed(&mut b, &host, 1100, n));
        }
        writer.shutdown().unwrap();
        let held = std::fs::read(file_of(dir.path())).unwrap();
        assert!(contains(&held, "zoom-marker"));

        let writer = Writer::spawn(Store::open(dir.path()).unwrap(), Duration::from_secs(60));
        let stats = writer.stats();
        writer.submit(zoomed(&mut b, "zoom-marker-two.test", 1100, 2));
        writer.submit(b.emit(Event::SiteZoomsCleared).unwrap());
        writer.submit(zoomed(&mut b, "after.test", 1210, 3));
        writer.shutdown().unwrap();
        assert_eq!((stats.clears(), stats.failed_writes()), (1, 0));
        let bytes = std::fs::read(file_of(dir.path())).unwrap();
        assert!(!contains(&bytes, "zoom-marker"));
        let zoom = Store::open(dir.path()).unwrap().load_zoom().unwrap();
        assert_eq!((zoom.site_count(), zoom.of_site("after.test")), (1, 1210));
    }

    #[test]
    fn a_failed_clear_of_the_zoomed_sites_is_tried_again_and_nothing_comes_back() {
        let (dir, store) = temp_store();
        // The write of what waits fails, and so does the clear.
        store.fail_writes.store(2, Ordering::Relaxed);
        let mut b = Browser::new();
        b.open(1, "https://a.test/", "A", false).unwrap();
        let writer = Writer::spawn(store, Duration::from_millis(30));
        let stats = writer.stats();
        writer.submit(zoomed(&mut b, "waiting.test", 1100, 1));
        writer.submit(b.emit(Event::SiteZoomsCleared).unwrap());
        writer.submit(zoomed(&mut b, "after.test", 1100, 2));
        wait_until(|| stats.clears() == 1);
        assert!(writer.shutdown().is_err());
        assert_eq!(stats.failed_writes(), 2);
        let zoom = Store::open(dir.path()).unwrap().load_zoom().unwrap();
        assert_eq!((zoom.site_count(), zoom.of_site("after.test")), (1, 1100));
    }
}
