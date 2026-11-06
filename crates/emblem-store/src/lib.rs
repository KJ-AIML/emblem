//! `emblem-store` (L3): the only `redb` user. `ProfileTx` (profile isolation is the store's type),
//! migrations and the debounced writer. One file per profile; `compact()` after every clear
//! (ADR-003).
//!
//! - `Store` opens one profile's file (`<profile folder>/emblem.redb`) and reads it back:
//!   `load_session`, `load_history`, `load_settings`. A second open of the same folder is
//!   `StoreError::Locked` (redb's file lock).
//! - `Persisted<Record>` is the only thing the store writes, and `Persisted::from_event` is the
//!   only way to make one: it says `None` to anything private (R4).
//! - `Writer` takes the records on a background thread and writes them at most once per
//!   debounce interval, flushing on shutdown.
//! - `profile_dir` gives each world its own folder (R9).
//!
//! The values are JSON bytes, one table per kind of record (`tables`). A record that cannot be
//! read is set aside, not overwritten (`quarantine`).
//!
//! Layer rules: ADR-001 "Crate tree"; checked by `cargo xtask verify` (layers).

mod persisted;
mod quarantine;
mod tables;
mod tx;
mod writer;

use std::fs;
use std::path::{Path, PathBuf};

use emblem_blueprint::Settings;
use emblem_domain::history::Entry;
use emblem_domain::{History, SessionDoc};
use emblem_primitives::{Clock, World};
use redb::{Database, ReadableDatabase, ReadableTable};

pub use persisted::{Persisted, Record};
pub use tx::ProfileTx;
pub use writer::{Writer, WriterHandle, WriterStats};

/// Why the store could not do what was asked. A failure is a value: nothing here panics.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StoreError {
    /// The profile's file is open already (another Emblem on this profile, or this one twice).
    #[error("the profile is already open")]
    Locked,
    /// The file system or the database refused; the text is the reason.
    #[error("store I/O error: {0}")]
    Io(String),
    /// The file is not a database this version can use (damaged, or from an older file format
    /// that needs a manual upgrade).
    #[error("the profile file is corrupt or unreadable")]
    Corrupt,
    /// A record is over 16 MiB (the number is its size in bytes). It is refused on write, because
    /// a read would set it aside.
    #[error("a record of {0} bytes is over the 16 MiB limit")]
    TooLarge(usize),
}

/// The most passes `compact` makes over the file.
const COMPACT_PASSES: usize = 64;

/// A redb error as the store's: the lock is `Locked`, a file that is not a usable database is
/// `Corrupt`, the rest is `Io` with redb's words. (A file that is not a redb database at all is
/// reported by redb as an I/O error of kind `InvalidData`, so that kind is `Corrupt` too.)
fn redb_err(e: impl Into<redb::Error>) -> StoreError {
    match e.into() {
        redb::Error::DatabaseAlreadyOpen => StoreError::Locked,
        redb::Error::Corrupted(_) | redb::Error::UpgradeRequired(_) => StoreError::Corrupt,
        redb::Error::Io(e) if e.kind() == std::io::ErrorKind::InvalidData => StoreError::Corrupt,
        other => StoreError::Io(other.to_string()),
    }
}

/// An `std::io::Error` as the store's.
fn io_err(e: &std::io::Error) -> StoreError {
    StoreError::Io(e.to_string())
}

/// One profile's database. It holds the file lock until it is dropped.
pub struct Store {
    db: Database,
    /// Test only: how many of the next `write` calls fail at once, as a disk that errors would.
    #[cfg(test)]
    pub(crate) fail_writes: std::sync::atomic::AtomicUsize,
}

impl std::fmt::Debug for Store {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Store").finish_non_exhaustive()
    }
}

impl Store {
    /// Opens the profile in `dir` (the folder is created if it is missing): the file is
    /// `<dir>/emblem.redb`, created empty on the first open. A second `open` of the same folder
    /// while the first `Store` lives fails with `StoreError::Locked`.
    pub fn open(dir: &Path) -> Result<Store, StoreError> {
        fs::create_dir_all(dir).map_err(|e| io_err(&e))?;
        // `create` opens the file if it is a database and makes it if there is none. The file
        // lock is redb's: a second open while this one lives is `DatabaseAlreadyOpen`.
        let db = Database::create(dir.join(tables::FILE_NAME)).map_err(redb_err)?;
        // Every table exists from the first open, so a read never meets a missing one.
        let txn = db.begin_write().map_err(redb_err)?;
        for table in tables::ALL {
            txn.open_table(table).map_err(redb_err)?;
        }
        txn.commit().map_err(redb_err)?;
        Ok(Store {
            db,
            #[cfg(test)]
            fail_writes: std::sync::atomic::AtomicUsize::new(0),
        })
    }

    /// Runs `f` on a write transaction and commits it when `f` returns `Ok`. When `f` returns
    /// `Err`, nothing it did is kept and the error comes back.
    pub fn write(
        &self,
        f: impl FnOnce(&mut ProfileTx) -> Result<(), StoreError>,
    ) -> Result<(), StoreError> {
        #[cfg(test)]
        {
            use std::sync::atomic::Ordering;
            let left = self.fail_writes.load(Ordering::Relaxed);
            if left > 0 {
                self.fail_writes.store(left - 1, Ordering::Relaxed);
                return Err(StoreError::Io("injected failure".to_owned()));
            }
        }
        let txn = self.db.begin_write().map_err(redb_err)?;
        let mut tx = ProfileTx { txn };
        match f(&mut tx) {
            Ok(()) => tx.txn.commit().map_err(redb_err),
            Err(e) => {
                // Nothing of the closure is kept. If the abort itself fails the transaction is
                // dropped, which aborts it too; the closure's error is the one to report.
                let _ = tx.txn.abort();
                Err(e)
            }
        }
    }

    /// The session that was stored, or `None`. A record that cannot be read (not a session,
    /// from a newer version, or over 16 MiB) is moved to the quarantine table under
    /// `session.unreadable-<millis>` (`millis` is `clock.now()`) and the answer is `Ok(None)`.
    pub fn load_session(&self, clock: &dyn Clock) -> Result<Option<SessionDoc>, StoreError> {
        self.load_current(tables::SESSION, "session", clock, |bytes| {
            SessionDoc::from_json(bytes).ok()
        })
    }

    /// The settings that were stored, or `Settings::default()` when there are none. A record
    /// that cannot be read (not a JSON object, or over 16 MiB) is moved to the quarantine table
    /// under `settings.unreadable-<millis>`; the defaults come back and are not written, so
    /// the original bytes stay where they are until a new `Settings` record is written.
    pub fn load_settings(&self, clock: &dyn Clock) -> Result<Settings, StoreError> {
        let stored = self.load_current(tables::SETTINGS, "settings", clock, |bytes| {
            serde_json::from_slice::<Settings>(bytes).ok()
        })?;
        Ok(stored.unwrap_or_default())
    }

    /// The history, rebuilt from the stored pages with `History::record`, so the cap, the
    /// credential stripping and the key rules apply again. A row that cannot be read is skipped
    /// (and left where it is).
    pub fn load_history(&self) -> Result<History, StoreError> {
        let txn = self.db.begin_read().map_err(redb_err)?;
        let table = txn.open_table(tables::VISITS).map_err(redb_err)?;
        let mut rows = Vec::new();
        for row in table.iter().map_err(redb_err)? {
            let (_, value) = row.map_err(redb_err)?;
            let bytes = value.value();
            if bytes.len() > quarantine::MAX_RECORD_BYTES {
                continue;
            }
            if let Ok(entry) = serde_json::from_slice::<Entry>(bytes) {
                rows.push(entry);
            }
        }
        // Replayed oldest first, so each page is recorded as the visit that last touched it and
        // the cap drops the pages it would have dropped had they been visited in this order.
        rows.sort_by(|a, b| {
            a.last
                .cmp(&b.last)
                .then_with(|| a.url.as_str().cmp(b.url.as_str()))
        });
        let mut history = History::default();
        for stored in rows {
            let key = History::key(&stored.url);
            let before = history.entries.get(&key).map_or(0, |e| e.count);
            history.record(&stored.url, &stored.title, stored.last);
            // `record` counts one visit; the row says how many there were. (A page that is in
            // twice, under two spellings of one key, adds up.)
            if let Some(entry) = history.entries.get_mut(&key) {
                entry.count = before.saturating_add(stored.count.max(1));
            }
        }
        Ok(history)
    }

    /// Compacts the file: the pages that deleted data left behind are given back. ADR-003: it
    /// runs after every clear, never on a timer. It needs `&mut self`, so no transaction is
    /// open while it runs.
    pub fn compact(&mut self) -> Result<(), StoreError> {
        // redb says when it could go no further (`false`); the bound is there so a surprise
        // cannot make this loop for ever.
        for _ in 0..COMPACT_PASSES {
            if !self.db.compact().map_err(redb_err)? {
                break;
            }
        }
        Ok(())
    }

    /// The one row of `table`, read inside a write transaction so that an unreadable one can be
    /// moved to the quarantine table in the same step. Commits only when it moved something.
    fn load_current<T>(
        &self,
        table: tables::Table,
        kind: &str,
        clock: &dyn Clock,
        parse: impl FnOnce(&[u8]) -> Option<T>,
    ) -> Result<Option<T>, StoreError> {
        let txn = self.db.begin_write().map_err(redb_err)?;
        match quarantine::load_current(&txn, table, kind, clock.now(), parse) {
            Ok((value, true)) => {
                txn.commit().map_err(redb_err)?;
                Ok(value)
            }
            Ok((value, false)) => {
                txn.abort().map_err(redb_err)?;
                Ok(value)
            }
            Err(e) => {
                let _ = txn.abort();
                Err(e)
            }
        }
    }
}

/// The folder of the profile of `world` under `home`: `<home>/Library/Application Support/Emblem`
/// for the real world and `.../Emblem (<name>)` for a named one (R9: every test world has a
/// folder of its own, so a test run never opens the real profile).
pub fn profile_dir(home: &Path, world: &World) -> PathBuf {
    home.join("Library")
        .join("Application Support")
        .join(world.folder_name())
}

/// Test helpers: raw reads and writes of a table, to set up what the store itself would never
/// write (an unreadable record).
#[cfg(test)]
impl Store {
    pub(crate) fn raw_put(&self, table: tables::Table, key: &str, value: &[u8]) {
        let txn = self.db.begin_write().unwrap();
        {
            let mut t = txn.open_table(table).unwrap();
            t.insert(key, value).unwrap();
        }
        txn.commit().unwrap();
    }

    pub(crate) fn raw_remove(&self, table: tables::Table, key: &str) {
        let txn = self.db.begin_write().unwrap();
        {
            let mut t = txn.open_table(table).unwrap();
            t.remove(key).unwrap();
        }
        txn.commit().unwrap();
    }

    pub(crate) fn raw_get(&self, table: tables::Table, key: &str) -> Option<Vec<u8>> {
        let txn = self.db.begin_read().unwrap();
        let t = txn.open_table(table).unwrap();
        t.get(key).unwrap().map(|g| g.value().to_vec())
    }

    pub(crate) fn raw_keys(&self, table: tables::Table) -> Vec<String> {
        let txn = self.db.begin_read().unwrap();
        let t = txn.open_table(table).unwrap();
        t.iter()
            .unwrap()
            .map(|row| row.unwrap().0.value().to_owned())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::persisted::fixtures::*;
    use crate::tables::VISITS;
    use emblem_primitives::Millis;
    use emblem_testkit::FakeClock;

    #[test]
    fn second_open_is_locked() {
        let dir = tempfile::tempdir().unwrap();
        let first = Store::open(dir.path()).unwrap();
        // The same folder, while the first store lives.
        assert_eq!(Store::open(dir.path()).unwrap_err(), StoreError::Locked);
        // Another folder is another profile: no lock between them.
        let other = tempfile::tempdir().unwrap();
        let second = Store::open(other.path()).unwrap();
        // Once the first is dropped the lock is free again.
        drop(first);
        drop(second);
        assert!(Store::open(dir.path()).is_ok());
    }

    #[test]
    fn open_creates_the_folder_and_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir
            .path()
            .join("Library")
            .join("Application Support")
            .join("Emblem (t1)");
        assert!(!profile.exists());
        let store = Store::open(&profile).unwrap();
        assert!(profile.join("emblem.redb").is_file());
        // A new profile has no session, no history and default settings.
        let clock = FakeClock::new(1);
        assert_eq!(store.load_session(&clock).unwrap(), None);
        assert!(store.load_history().unwrap().is_empty());
        assert_eq!(store.load_settings(&clock).unwrap(), Settings::default());
    }

    #[test]
    fn a_file_that_is_not_a_database_is_corrupt() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("emblem.redb"), vec![b'x'; 8192]).unwrap();
        assert_eq!(Store::open(dir.path()).unwrap_err(), StoreError::Corrupt);
    }

    #[test]
    fn data_survives_a_reopen() {
        let dir = tempfile::tempdir().unwrap();
        {
            let store = Store::open(dir.path()).unwrap();
            store.write(|tx| tx.put(&session_record("kept"))).unwrap();
        }
        let store = Store::open(dir.path()).unwrap();
        let doc = store.load_session(&FakeClock::new(1)).unwrap().unwrap();
        assert_eq!(doc.tabs[0].title, "kept");
    }

    #[test]
    fn profile_dirs_per_world() {
        let home = Path::new("/Users/someone");
        let support = home.join("Library").join("Application Support");
        let real = profile_dir(home, &World::Real);
        assert_eq!(real, support.join("Emblem"));
        let t1 = World::parse("t1").unwrap();
        let t2 = World::parse("t2").unwrap();
        assert_eq!(profile_dir(home, &t1), support.join("Emblem (t1)"));
        assert_eq!(profile_dir(home, &t2), support.join("Emblem (t2)"));
        // Every world has a folder of its own, and none of them is the real one (R9).
        assert_ne!(profile_dir(home, &t1), profile_dir(home, &t2));
        assert_ne!(profile_dir(home, &t1), real);
        assert_ne!(profile_dir(home, &t2), real);
    }

    #[test]
    fn worlds_do_not_see_each_others_data() {
        // R9 end to end: three worlds under one home, open at the same time (their folders are
        // different, so their locks are too), and a write in one is invisible in the others.
        let home = tempfile::tempdir().unwrap();
        let worlds = [
            World::Real,
            World::parse("t1").unwrap(),
            World::parse("t2").unwrap(),
        ];
        let stores: Vec<Store> = worlds
            .iter()
            .map(|w| Store::open(&profile_dir(home.path(), w)).unwrap())
            .collect();
        stores[1]
            .write(|tx| tx.put(&session_record("only in t1")))
            .unwrap();
        let clock = FakeClock::new(1);
        assert!(stores[1].load_session(&clock).unwrap().is_some());
        assert_eq!(stores[0].load_session(&clock).unwrap(), None);
        assert_eq!(stores[2].load_session(&clock).unwrap(), None);
        // One file per world, in its own folder.
        for w in &worlds {
            assert!(profile_dir(home.path(), w).join("emblem.redb").is_file());
        }
    }

    #[test]
    fn load_history_rebuilds_through_record() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let row = |page: &str, title: &str, count: u32, last: u64| {
            format!(r#"{{"url":"{page}","title":"{title}","count":{count},"last":{last}}}"#)
        };
        // A good row keeps its count and last visit.
        store.raw_put(
            VISITS,
            "https://a.test/",
            row("https://a.test/", "A", 7, 700).as_bytes(),
        );
        // Credentials and a fragment in a stored URL are stripped again: key and entry.
        store.raw_put(
            VISITS,
            "https://u:s3cret@b.test/x#frag",
            row("https://u:s3cret@b.test/x#frag", "B", 2, 200).as_bytes(),
        );
        // Bad rows are skipped: not JSON, a missing field, a scheme that is not allowed, an
        // `about:` page.
        store.raw_put(VISITS, "junk", b"not json");
        store.raw_put(VISITS, "https://c.test/", br#"{"url":"https://c.test/"}"#);
        store.raw_put(
            VISITS,
            "javascript:alert(1)",
            row("javascript:alert(1)", "J", 1, 1).as_bytes(),
        );
        store.raw_put(
            VISITS,
            "about:blank",
            row("about:blank", "", 1, 1).as_bytes(),
        );

        let h = store.load_history().unwrap();
        assert_eq!(h.len(), 2, "{h:?}");
        let a = h.get(&url("https://a.test/")).unwrap();
        assert_eq!((a.count, a.last, a.title.as_str()), (7, Millis(700), "A"));
        let b = h.get(&url("https://b.test/x")).unwrap();
        assert_eq!((b.count, b.last, b.title.as_str()), (2, Millis(200), "B"));
        assert!(h.entries.contains_key("https://b.test/x"));
        let dump = format!("{h:?}{}", serde_json::to_string(&h).unwrap());
        assert!(!dump.contains("s3cret"), "{dump}");
        // The bad rows were left alone: nothing is deleted or quarantined by a history load.
        assert_eq!(store.raw_keys(VISITS).len(), 6);
        assert!(store.raw_keys(tables::QUARANTINE).is_empty());
    }

    #[test]
    fn load_history_applies_the_cap_again() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let cap = emblem_domain::history::HISTORY_CAP;
        // One more page than the history keeps (a store that ran with an older, larger cap, or
        // a file that was written by hand). Page 0 is the oldest and has the lowest score.
        let txn = store.db.begin_write().unwrap();
        {
            let mut t = txn.open_table(VISITS).unwrap();
            for i in 0..=cap {
                let page = format!("https://site{i}.test/");
                let row = format!(
                    r#"{{"url":"{page}","title":"t","count":1,"last":{}}}"#,
                    1_000 + i
                );
                t.insert(page.as_str(), row.as_bytes()).unwrap();
            }
        }
        txn.commit().unwrap();
        let h = store.load_history().unwrap();
        assert_eq!(h.len(), cap);
        assert!(h.get(&url("https://site0.test/")).is_none());
        assert!(h.get(&url(&format!("https://site{cap}.test/"))).is_some());
    }

    #[test]
    fn compact_keeps_the_data_and_gives_the_space_back() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path()).unwrap();
        store.write(|tx| tx.put(&session_record("stays"))).unwrap();
        store.raw_put(VISITS, "big", &vec![b'z'; 4 * 1024 * 1024]);
        let file = dir.path().join("emblem.redb");
        let before = fs::metadata(&file).unwrap().len();
        assert!(before >= 4 * 1024 * 1024, "{before}");

        // Deleting is not erasing: the file keeps its size.
        store.raw_remove(VISITS, "big");
        assert!(fs::metadata(&file).unwrap().len() >= 4 * 1024 * 1024);
        // Compacting gives the pages back (ADR-003: this is what makes a clear true on disk).
        store.compact().unwrap();
        let after = fs::metadata(&file).unwrap().len();
        assert!(after < 1024 * 1024, "{before} -> {after}");
        // The data is still there, and the store still works.
        let doc = store.load_session(&FakeClock::new(1)).unwrap().unwrap();
        assert_eq!(doc.tabs[0].title, "stays");
        store.write(|tx| tx.put(&session_record("after"))).unwrap();
    }

    #[test]
    fn redb_errors_map_to_store_errors() {
        assert_eq!(
            redb_err(redb::DatabaseError::DatabaseAlreadyOpen),
            StoreError::Locked
        );
        assert_eq!(
            redb_err(redb::StorageError::Corrupted("x".to_owned())),
            StoreError::Corrupt
        );
        assert_eq!(
            redb_err(redb::DatabaseError::UpgradeRequired(2)),
            StoreError::Corrupt
        );
        assert!(matches!(
            redb_err(redb::StorageError::PreviousIo),
            StoreError::Io(_)
        ));
        let invalid = std::io::Error::new(std::io::ErrorKind::InvalidData, "not a database");
        assert_eq!(
            redb_err(redb::StorageError::Io(invalid)),
            StoreError::Corrupt
        );
        let denied = std::io::Error::new(std::io::ErrorKind::PermissionDenied, "no");
        assert!(matches!(
            redb_err(redb::StorageError::Io(denied)),
            StoreError::Io(_)
        ));
    }
}
