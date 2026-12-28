//! `emblem-store` (L3): the only `redb` user. `ProfileTx` (profile isolation is the store's type),
//! a profile format stamp and the debounced writer. One file per profile; `compact()` after every
//! clear (ADR-003).
//!
//! **Format and migrations.** The file carries a format number (`PROFILE_FORMAT`, 1: the `meta`
//! table's `profile_format` row). A file without it is format 1 (every P2 and P3 file: P3's changes
//! were all additive) and `Store::open` writes the stamp; a file stamped above this build's number
//! is refused at open with `StoreError::NewerFormat` before this build writes any content (the app's
//! open failure path logs it and exits; nothing is truncated), and one whose stamp is no number is
//! `Corrupt`, likewise left as it is. "Left as it is" means: the stamp is read through a read-only
//! open, so a file that was closed cleanly is left byte for byte; one that needs redb's own
//! recovery (the newer Emblem was killed) cannot be read that way, and `Database::create` recovers
//! it first (redb's repair, by the redb that wrote it: no content changes) before the refusal.
//! There are **no migrations yet**: the first change that an older
//! build cannot read must bump `PROFILE_FORMAT` and bring its own migration. Until a later build
//! does, the row loaders of an older build still delete a history, icon or download row they cannot
//! parse (`load_history`, `load_icons`, `load_downloads`): the stamp is what keeps them off a
//! newer file.
//!
//! - `Store` opens one profile's file (`<profile folder>/emblem.redb`) and reads it back:
//!   `load_session`, `load_history`, `load_settings`, `load_icons`, `load_downloads`,
//!   `load_bookmarks`, `load_curtain`, `load_zoom`; the history, icon and download loads also prune their tables to what they
//!   give back. A second open of the same folder is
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

pub mod activity;
mod curtain;
mod persisted;
mod profile_files;
mod quarantine;
mod socket;
mod tables;
mod tx;
mod writer;
mod zoom;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use emblem_blueprint::Settings;
use emblem_domain::history::{Entry, HISTORY_CAP};
use emblem_domain::icons;
use emblem_domain::{
    BookmarkTree, DownloadEntry, History, IconKey, Png, Profiles, SessionDoc, Spaces,
};
use emblem_primitives::{Clock, DownloadId, Millis, World};
use redb::{Database, ReadableDatabase, ReadableTable};

pub use curtain::CurtainLoad;
pub use persisted::{Persisted, ProfilesDoc, Record, SpacesDoc, VaultNeverDoc};
pub use profile_files::{
    MAX_PENDING_REMOVES, PENDING_REMOVE_FILE, note_pending_remove, pending_removes, profile_folder,
    remove_profile, retry_pending_removes,
};
#[cfg(unix)]
pub use socket::check_socket_dir;
pub use socket::{
    MAX_SOCKET_PATH, SCRIPT_SOCKET_FILE, SOCKET_DIR_MODE, SocketDirProblem, SocketPlace,
    client_socket_path, script_pipe_name, script_socket_path, script_socket_place,
    socket_dir_problem, socket_tmp_dir,
};
use tx::IconRow;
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
    /// The profile was written by a newer Emblem: its format stamp (`PROFILE_FORMAT`) is above
    /// the one this build reads. This build wrote no content to it: a file that was closed cleanly is
    /// byte for byte as it was (the stamp is read through a read-only open); one that needed redb's
    /// own recovery was recovered first, which changes no content.
    #[error(
        "this profile was written by a newer Emblem (profile format {found}; this one reads format {supported} and below): it was not opened and nothing in it was changed. Open it with the newer Emblem, or update this one"
    )]
    NewerFormat { found: u32, supported: u32 },
}

/// What reading the bookmarks took (`Store::load_bookmarks_report`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BookmarksOutcome {
    /// The document read as it was, or there was none.
    Clean,
    /// The document read after a row was mended; the original is in quarantine
    /// (`bookmarks.repaired-<ms>`).
    Repaired,
    /// The document could not be used and was moved to quarantine whole
    /// (`bookmarks.unreadable-<ms>`): the tree is empty.
    SetAside,
}

/// The bookmarks as read, and how.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BookmarksLoad {
    pub tree: BookmarkTree,
    pub outcome: BookmarksOutcome,
}

/// The profile format this build reads and writes (the `meta` table's `profile_format` row): 1 is
/// every P2 and P3 file, stamped or not. A build refuses a file stamped with a number above its
/// own (`StoreError::NewerFormat`) and writes the stamp to a file that has none.
pub const PROFILE_FORMAT: u32 = 1;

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

/// The number in a format stamp: ASCII digits and nothing else (`None` for anything else, which is
/// a file this build cannot vouch for). A number too large for a `u32` reads as `u32::MAX`: it is
/// above every format there is, which is all the caller asks.
fn read_stamp(bytes: &[u8]) -> Option<u32> {
    if bytes.is_empty() || !bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let text = std::str::from_utf8(bytes).ok()?;
    Some(text.parse::<u32>().unwrap_or(u32::MAX))
}

/// The stamp of the file at `path` as it can be read without opening it for writing: `None` when
/// the file cannot be read that way or has no stamp (`Some(None)` is a stamp that is no number).
fn peek_stamp(path: &Path) -> Option<Option<u32>> {
    let db = redb::ReadOnlyDatabase::open(path).ok()?;
    let txn = db.begin_read().ok()?;
    let table = txn.open_table(tables::META).ok()?;
    let row = table.get(tables::FORMAT_KEY).ok()??;
    Some(read_stamp(row.value()))
}

/// What a stamp (`None`: there is none; `Some(None)`: it is no number) means for opening: a number
/// above `PROFILE_FORMAT` is `NewerFormat`, one that is no number is `Corrupt`.
fn refuse_unusable(stamp: Option<Option<u32>>) -> Result<(), StoreError> {
    match stamp {
        Some(None) => Err(StoreError::Corrupt),
        Some(Some(found)) if found > PROFILE_FORMAT => Err(StoreError::NewerFormat {
            found,
            supported: PROFILE_FORMAT,
        }),
        _ => Ok(()),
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
    /// Test only: every `write` panics while this is set, as a bug under the writer thread would.
    #[cfg(test)]
    pub(crate) panic_writes: std::sync::atomic::AtomicBool,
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
        let path = dir.join(tables::FILE_NAME);
        // The format is looked at first, with the file opened for reading only: opening a redb file
        // for writing changes it even when nothing is written (its header, 14 KB of a 1 MB file
        // in a test), and a profile from a newer Emblem must be left byte for byte as it is.
        // Only what the stamp says is used; a file that cannot be read this way (it is locked, it
        // needs redb's repair, it is new) goes on to the normal open, which looks again.
        refuse_unusable(peek_stamp(&path))?;
        // `create` opens the file if it is a database and makes it if there is none. The file
        // lock is redb's: a second open while this one lives is `DatabaseAlreadyOpen`.
        let db = Database::create(&path).map_err(redb_err)?;
        let txn = db.begin_write().map_err(redb_err)?;
        // The same look inside the transaction (a file the peek could not read): the transaction
        // is dropped when it refuses, so what `open_table` made in it is not kept.
        let stamped = {
            let meta = txn.open_table(tables::META).map_err(redb_err)?;
            let row = meta.get(tables::FORMAT_KEY).map_err(redb_err)?;
            row.map(|stamp| read_stamp(stamp.value()))
        };
        if let Err(refused) = refuse_unusable(stamped) {
            let _ = txn.abort();
            return Err(refused);
        }
        // Every table exists from the first open, so a read never meets a missing one.
        for table in tables::ALL {
            txn.open_table(table).map_err(redb_err)?;
        }
        // A file with no stamp is format 1 (P2, or P3 before the stamp): it gets one now.
        if stamped != Some(Some(PROFILE_FORMAT)) {
            let mut meta = txn.open_table(tables::META).map_err(redb_err)?;
            meta.insert(tables::FORMAT_KEY, PROFILE_FORMAT.to_string().as_bytes())
                .map_err(redb_err)?;
        }
        txn.commit().map_err(redb_err)?;
        Ok(Store {
            db,
            #[cfg(test)]
            fail_writes: std::sync::atomic::AtomicUsize::new(0),
            #[cfg(test)]
            panic_writes: std::sync::atomic::AtomicBool::new(false),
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
            if self.panic_writes.load(Ordering::Relaxed) {
                // Unwinds like a panic, without the panic hook's output.
                std::panic::resume_unwind(Box::new("Store::panic_writes"));
            }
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
        self.load_current(
            tables::SESSION,
            "session",
            quarantine::MAX_RECORD_BYTES,
            clock,
            |bytes| SessionDoc::from_json(bytes).ok(),
        )
    }

    /// The spaces that were stored (the `spaces` table), repaired by `Spaces::from_parts` and given
    /// back the mark of ids that were used (`SpacesDoc::next`, `Spaces::with_next`: a row without
    /// one is as before, the list decides), or
    /// `Spaces::default()` (one Personal space) when there are none: a profile written before spaces
    /// existed has no row, and opens as one space. A record that cannot be read (not a spaces
    /// document, or over 16 MiB) is moved to the quarantine table under `spaces.unreadable-<millis>`
    /// and the default comes back; it is not written until a new `Record::Spaces` is.
    pub fn load_spaces(&self, clock: &dyn Clock) -> Result<Spaces, StoreError> {
        Ok(self
            .load_spaces_stored(clock)?
            .unwrap_or_else(Spaces::default))
    }

    /// `load_spaces`, but `None` when the file has no usable spaces row (a profile that was just made,
    /// or written before spaces existed, or whose row was unreadable and set aside), so the caller
    /// can tell "no spaces yet" from "one space the person kept": the app starts a new profile with
    /// a home space named after the profile, and any other file with `Spaces::default()`.
    pub fn load_spaces_stored(&self, clock: &dyn Clock) -> Result<Option<Spaces>, StoreError> {
        let stored = self.load_current(
            tables::SPACES,
            "spaces",
            quarantine::MAX_RECORD_BYTES,
            clock,
            |bytes| serde_json::from_slice::<SpacesDoc>(bytes).ok(),
        )?;
        Ok(stored.map(|doc| Spaces::from_parts(doc.list, doc.current).with_next(doc.next)))
    }

    /// The profiles that were stored (the `profiles` table of the world's file), repaired by
    /// `Profiles::from_parts` (Personal first and present), or `Profiles::default()` (Personal
    /// alone) when there are none. An unreadable record is set aside as for `load_spaces`, under
    /// `profiles.unreadable-<millis>`.
    pub fn load_profiles(&self, clock: &dyn Clock) -> Result<Profiles, StoreError> {
        let stored = self.load_current(
            tables::PROFILES,
            "profiles",
            quarantine::MAX_RECORD_BYTES,
            clock,
            |bytes| serde_json::from_slice::<ProfilesDoc>(bytes).ok(),
        )?;
        Ok(stored.map_or_else(Profiles::default, |doc| {
            Profiles::from_parts(doc.list, doc.current).with_next(doc.next)
        }))
    }

    /// The vault's Never sites that were stored (the `vault_never` table of the world's file, P4),
    /// or none. A file written before P4 has the table empty (`open` makes it) and gives none. An
    /// unreadable record is set aside as for `load_profiles`, under `vault_never.unreadable-<millis>`.
    pub fn load_vault_never(&self, clock: &dyn Clock) -> Result<BTreeSet<String>, StoreError> {
        let stored = self.load_current(
            tables::VAULT_NEVER,
            "vault_never",
            quarantine::MAX_RECORD_BYTES,
            clock,
            |bytes| serde_json::from_slice::<VaultNeverDoc>(bytes).ok(),
        )?;
        Ok(stored.map_or_else(BTreeSet::new, |doc| doc.sites.into_iter().collect()))
    }

    /// The settings that were stored, or `Settings::default()` when there are none. A record
    /// that cannot be read (not a JSON object, or over 16 MiB) is moved to the quarantine table
    /// under `settings.unreadable-<millis>` and stays there. The defaults come back but are
    /// not written: the `settings` table has no row until a new `Settings` record is written.
    pub fn load_settings(&self, clock: &dyn Clock) -> Result<Settings, StoreError> {
        let stored = self.load_current(
            tables::SETTINGS,
            "settings",
            quarantine::MAX_RECORD_BYTES,
            clock,
            |bytes| serde_json::from_slice::<Settings>(bytes).ok(),
        )?;
        Ok(stored.unwrap_or_default())
    }

    /// The bookmarks that were stored, or a tree with the root and the Bar and nothing else
    /// (`load_bookmarks_report`, without the account of what had to be done).
    pub fn load_bookmarks(&self, clock: &dyn Clock) -> Result<BookmarkTree, StoreError> {
        self.load_bookmarks_report(clock).map(|load| load.tree)
    }

    /// The bookmarks that were stored, and what reading them took (`BookmarksOutcome`).
    ///
    /// - **Clean**: the document read as it was (or there was none: the tree has the root and the
    ///   Bar and nothing else, and nothing is written).
    /// - **Repaired**: the document read, but a row was mended (`BookmarkTree::from_json_report`: a
    ///   long title cut, an address parsed again, a link whose address cannot be used dropped,
    ///   alone). The original bytes are kept in the quarantine table under
    ///   `bookmarks.repaired-<millis>` (`millis` is `clock.now()`), and the row holds the mended
    ///   document from now on, so the next launch reads it clean.
    /// - **SetAside**: the document is over 4 MiB (`MAX_BOOKMARKS_BYTES`, not parsed) or its
    ///   structure is broken (a cycle, a repeated id, a missing root or Bar, a node past the
    ///   limits, another version). It is moved to the quarantine table under
    ///   `bookmarks.unreadable-<millis>` and stays there; the tree is empty and nothing is written
    ///   until a new `Bookmarks` record is.
    ///
    /// A *store error* (`Err`: the file could not be read at all) is none of these: nothing was set
    /// aside and what is on disk may be good, so the caller must not write the bookmarks that run
    /// (the app makes the kind read-only). A clear of the history never takes these quarantine rows.
    pub fn load_bookmarks_report(&self, clock: &dyn Clock) -> Result<BookmarksLoad, StoreError> {
        let txn = self.db.begin_write().map_err(redb_err)?;
        match quarantine::load_bookmarks(&txn, clock.now()) {
            Ok((load, true)) => {
                txn.commit().map_err(redb_err)?;
                Ok(load)
            }
            Ok((load, false)) => {
                txn.abort().map_err(redb_err)?;
                Ok(load)
            }
            Err(e) => {
                let _ = txn.abort();
                Err(e)
            }
        }
    }

    /// The history, rebuilt from the stored pages, and the `visits` table made to match it.
    ///
    /// - The rows that can be read are scored with `Entry::frecency` at `clock.now()`; the best
    ///   `HISTORY_CAP` of them are replayed oldest first through `History::record`, so the cap,
    ///   the credential stripping and the key rules apply again. Sorting once and replaying only
    ///   the pages that stay makes the load O(n log n); replaying every row would cost a pass
    ///   over 10_000 entries for each row past the cap.
    /// - `record` counts one visit, so the stored count is put back (rows that land on one key
    ///   add up). The row's own key is not trusted: the key comes from `entry.url`.
    /// - Then, in one write transaction (none when nothing needs to change), the table is made
    ///   to hold exactly the rebuilt history: a row for a page the cap dropped, a row that does
    ///   not parse (not JSON, a missing field, a scheme that is not allowed) and a row under a
    ///   key that is not the page's clean key (a password or a fragment in it) are deleted, and
    ///   the page is written under its clean key. So the table stays at the cap, plus the pages
    ///   one session adds, instead of growing for ever.
    /// - A row over 16 MiB is not parsed: it is moved to the quarantine table under
    ///   `visit.oversized-<millis>` (`millis` is `clock.now()`) and removed from `visits`.
    pub fn load_history(&self, clock: &dyn Clock) -> Result<History, StoreError> {
        let now = clock.now();
        let mut rows: Vec<(String, Entry)> = Vec::new();
        let mut unreadable: Vec<String> = Vec::new();
        let mut oversized: Vec<String> = Vec::new();
        {
            let txn = self.db.begin_read().map_err(redb_err)?;
            let table = txn.open_table(tables::VISITS).map_err(redb_err)?;
            for row in table.iter().map_err(redb_err)? {
                let (key, value) = row.map_err(redb_err)?;
                let key = key.value().to_owned();
                let bytes = value.value();
                if bytes.len() > quarantine::MAX_RECORD_BYTES {
                    oversized.push(key);
                } else if let Ok(entry) = serde_json::from_slice::<Entry>(bytes) {
                    rows.push((key, entry));
                } else {
                    unreadable.push(key);
                }
            }
        }

        // Keep the best rows. Highest score first; on a tie the newer visit and then the larger
        // URL stay, as `History` drops the lower score, then the older visit, then the smaller
        // key.
        let mut order: Vec<(f64, usize)> = rows
            .iter()
            .enumerate()
            .map(|(i, (_, entry))| (entry.frecency(now), i))
            .collect();
        if order.len() > HISTORY_CAP {
            order.sort_by(|a, b| {
                let (ea, eb) = (&rows[a.1].1, &rows[b.1].1);
                b.0.total_cmp(&a.0)
                    .then_with(|| eb.last.cmp(&ea.last))
                    .then_with(|| eb.url.as_str().cmp(ea.url.as_str()))
            });
            order.truncate(HISTORY_CAP);
        }
        // Replayed oldest first, so each page is recorded as the visit that last touched it.
        order.sort_by(|a, b| {
            let (ea, eb) = (&rows[a.1].1, &rows[b.1].1);
            ea.last
                .cmp(&eb.last)
                .then_with(|| ea.url.as_str().cmp(eb.url.as_str()))
        });
        let mut history = History::default();
        for &(_, i) in &order {
            let stored = &rows[i].1;
            let key = History::key(&stored.url);
            let before = history.entries.get(&key).map_or(0, |e| e.count);
            history.record(&stored.url, &stored.title, stored.last);
            // `record` counts one visit; the row says how many there were.
            if let Some(entry) = history.entries.get_mut(&key) {
                entry.count = before.saturating_add(stored.count.max(1));
            }
        }

        // What is on disk and is not the history: go. What is the history and is not on disk as
        // it is (a page under its clean key): written.
        let on_disk: HashMap<&str, &Entry> = rows
            .iter()
            .map(|(key, entry)| (key.as_str(), entry))
            .collect();
        let mut remove = unreadable;
        remove.extend(
            rows.iter()
                .filter(|(key, _)| !history.entries.contains_key(key))
                .map(|(key, _)| key.clone()),
        );
        let mut write = Vec::new();
        for (key, entry) in &history.entries {
            if on_disk
                .get(key.as_str())
                .is_none_or(|stored| *stored != entry)
            {
                let bytes = serde_json::to_vec(entry)
                    .map_err(|e| StoreError::Io(format!("encode: {e}")))?;
                write.push((key.as_str(), bytes));
            }
        }
        if !remove.is_empty() || !write.is_empty() || !oversized.is_empty() {
            self.write(|tx| {
                quarantine::set_aside_rows(
                    &tx.txn,
                    tables::VISITS,
                    &oversized,
                    &quarantine::oversized_visit_key(now),
                )?;
                let mut visits = tx.txn.open_table(tables::VISITS).map_err(redb_err)?;
                for key in &remove {
                    visits.remove(key.as_str()).map_err(redb_err)?;
                }
                for (key, bytes) in &write {
                    visits.insert(*key, bytes.as_slice()).map_err(redb_err)?;
                }
                Ok(())
            })?;
        }
        Ok(history)
    }

    /// The site icons, and the `icons` table made to match them (as `load_history` does for the
    /// visits).
    ///
    /// - A row is used when its key is an `IconKey` as `IconKey::of` writes it and its value is
    ///   `{png, at}` with a PNG that passes `Png`'s check (64 KiB, 256 px a side). Any other row is
    ///   deleted. A row over `MAX_ICON_ROW_BYTES` is not parsed: it is moved to the quarantine
    ///   table under `icon.oversized-<millis>` (`millis` is `clock.now()`).
    /// - At most `ICON_CAP` sites and `ICON_BYTES_BUDGET` bytes of icons are kept (`icons::keep_count`),
    ///   the most recent: a site's time is the later of its row's `at` and the last visit `history`
    ///   has to a page on that site, so an icon fetched long ago for a site visited yesterday
    ///   stays. On a tie the larger key stays. The others are deleted from the table.
    ///
    /// Call it after `load_history`, with the history it gave. `load_icons_ranked` is the same read
    /// with the order kept.
    pub fn load_icons(
        &self,
        clock: &dyn Clock,
        history: &History,
    ) -> Result<BTreeMap<IconKey, Png>, StoreError> {
        Ok(self
            .load_icons_ranked(clock, history)?
            .into_iter()
            .collect())
    }

    /// `load_icons`, as a list with the most recently used site first (the rule that picks the ones
    /// kept; the larger key first on a tie): the app seeds the recency of the icons it starts with
    /// from it (`icons::IconRecency::seeded`), so the first evictions of a run drop the least
    /// recently used and not the smallest keys.
    pub fn load_icons_ranked(
        &self,
        clock: &dyn Clock,
        history: &History,
    ) -> Result<Vec<(IconKey, Png)>, StoreError> {
        let now = clock.now();
        let mut rows: Vec<(IconKey, IconRow)> = Vec::new();
        let mut remove: Vec<String> = Vec::new();
        let mut oversized: Vec<String> = Vec::new();
        {
            let txn = self.db.begin_read().map_err(redb_err)?;
            let table = txn.open_table(tables::ICONS).map_err(redb_err)?;
            for row in table.iter().map_err(redb_err)? {
                let (key, value) = row.map_err(redb_err)?;
                let text = key.value();
                let bytes = value.value();
                if bytes.len() > quarantine::MAX_ICON_ROW_BYTES {
                    oversized.push(text.to_owned());
                    continue;
                }
                let parsed =
                    IconKey::parse(text).zip(serde_json::from_slice::<IconRow>(bytes).ok());
                match parsed {
                    Some(row) => rows.push(row),
                    None => remove.push(text.to_owned()),
                }
            }
        }

        // The last visit to each site, from the history.
        let mut visited: HashMap<IconKey, Millis> = HashMap::new();
        for entry in history.entries.values() {
            if let Some(key) = IconKey::of(&entry.url) {
                let last = visited.entry(key).or_insert(entry.last);
                *last = (*last).max(entry.last);
            }
        }
        let recency =
            |(key, row): &(IconKey, IconRow)| visited.get(key).map_or(row.at, |v| (*v).max(row.at));
        rows.sort_by(|a, b| recency(b).cmp(&recency(a)).then_with(|| b.0.cmp(&a.0)));
        // The most recent run that fits both limits (`icons::keep_count`, the rule a run's
        // `IconStored` follows too).
        let kept = icons::keep_count(rows.iter().map(|(_, row)| row.png.bytes().len()));
        remove.extend(rows.drain(kept..).map(|(key, _)| key.as_str().to_owned()));

        if !remove.is_empty() || !oversized.is_empty() {
            self.write(|tx| {
                quarantine::set_aside_rows(
                    &tx.txn,
                    tables::ICONS,
                    &oversized,
                    &quarantine::oversized_icon_key(now),
                )?;
                let mut icons = tx.txn.open_table(tables::ICONS).map_err(redb_err)?;
                for key in &remove {
                    icons.remove(key.as_str()).map_err(redb_err)?;
                }
                Ok(())
            })?;
        }
        Ok(rows.into_iter().map(|(key, row)| (key, row.png)).collect())
    }

    /// The downloads list, and the `downloads` table made to match it (as `load_icons` does).
    ///
    /// - A row is used when its key is a download id (`tables::download_key`) and its value a
    ///   `DownloadEntry`; any other row is deleted. A row over `MAX_DOWNLOAD_ROW_BYTES` (64 KiB)
    ///   is not parsed: it is moved to the quarantine table under
    ///   `download.oversized-<millis>` (`millis` is `clock.now()`).
    /// - At most `downloads::DOWNLOAD_CAP` rows are kept: the oldest (`at`, then the smaller id)
    ///   are deleted (`downloads::prune`).
    pub fn load_downloads(
        &self,
        clock: &dyn Clock,
    ) -> Result<BTreeMap<DownloadId, DownloadEntry>, StoreError> {
        let now = clock.now();
        let mut rows: BTreeMap<DownloadId, DownloadEntry> = BTreeMap::new();
        let mut remove: Vec<String> = Vec::new();
        let mut oversized: Vec<String> = Vec::new();
        {
            let txn = self.db.begin_read().map_err(redb_err)?;
            let table = txn.open_table(tables::DOWNLOADS).map_err(redb_err)?;
            for row in table.iter().map_err(redb_err)? {
                let (key, value) = row.map_err(redb_err)?;
                let text = key.value();
                let bytes = value.value();
                if bytes.len() > quarantine::MAX_DOWNLOAD_ROW_BYTES {
                    oversized.push(text.to_owned());
                    continue;
                }
                let id = text
                    .parse::<u64>()
                    .ok()
                    .map(DownloadId)
                    .filter(|id| tables::download_key(*id) == text);
                match id.zip(serde_json::from_slice::<DownloadEntry>(bytes).ok()) {
                    Some((id, entry)) => {
                        rows.insert(id, entry);
                    }
                    None => remove.push(text.to_owned()),
                }
            }
        }
        let ages: Vec<(DownloadId, Millis)> = rows.iter().map(|(id, e)| (*id, e.at)).collect();
        for id in emblem_domain::downloads::prune(&ages) {
            rows.remove(&id);
            remove.push(tables::download_key(id));
        }
        if !remove.is_empty() || !oversized.is_empty() {
            self.write(|tx| {
                quarantine::set_aside_rows(
                    &tx.txn,
                    tables::DOWNLOADS,
                    &oversized,
                    &quarantine::oversized_download_key(now),
                )?;
                let mut table = tx.txn.open_table(tables::DOWNLOADS).map_err(redb_err)?;
                for key in &remove {
                    table.remove(key.as_str()).map_err(redb_err)?;
                }
                Ok(())
            })?;
        }
        Ok(rows)
    }

    /// **Bench seam (`cargo xtask bench`), not for the app.** Writes a session of `tabs` (URL and
    /// title each, in order) with tab `selected` selected, as if a person had opened them and quit.
    /// It goes the one way a record is made: each tab's `TabOpened` (a user tab, not private) and
    /// then `TabSelected` are applied to a fresh `BrowserState`, and the session written is the
    /// `Persisted::from_event` of the last event (R4 holds: nothing private can be in it).
    /// Replaces any stored session. `selected` past the end selects nothing.
    ///
    /// Only with the `bench-seed` feature (xtask's), or in this crate's own tests.
    #[cfg(any(test, feature = "bench-seed"))]
    #[doc(hidden)]
    pub fn seed_session_for_bench(
        &self,
        tabs: &[(emblem_primitives::SiteUrl, String)],
        selected: usize,
    ) -> Result<(), StoreError> {
        use emblem_domain::{BrowserState, Event, Tab};
        use emblem_primitives::Millis;

        let mut state = BrowserState::default();
        let mut last = None;
        let mut emit = |state: &mut BrowserState, event: Event| {
            state.apply(&event);
            if let Some(p) = Persisted::from_event(&event, state) {
                last = Some(p);
            }
        };
        let mut ids = Vec::with_capacity(tabs.len());
        for (url, title) in tabs {
            let id = state.ids.next_tab();
            let mut tab = Tab::new(id, Millis(0));
            tab.url = Some(url.clone());
            tab.title.clone_from(title);
            emit(&mut state, Event::TabOpened(tab));
            ids.push(id);
        }
        if let Some(id) = ids.get(selected) {
            emit(
                &mut state,
                Event::TabSelected {
                    id: *id,
                    at: Millis(0),
                },
            );
        }
        let Some(record) = last else {
            return Ok(());
        };
        self.write(|tx| tx.put(&record))
    }

    /// Clears the history from `since` on (`Record::HistoryCleared`; `Millis(0)` is everything)
    /// and compacts the file, so what was deleted is not left in it (ADR-003: after every clear).
    /// The writer calls this on its own thread (`WriterMsg::ClearHistory`), which owns the store.
    pub fn clear_history(&mut self, since: Millis) -> Result<(), StoreError> {
        self.write(|tx| tx.clear_history(since))?;
        self.compact()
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
        max_bytes: usize,
        clock: &dyn Clock,
        parse: impl FnOnce(&[u8]) -> Option<T>,
    ) -> Result<Option<T>, StoreError> {
        let txn = self.db.begin_write().map_err(redb_err)?;
        match quarantine::load_current(&txn, table, kind, max_bytes, clock.now(), parse) {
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

/// The operating system whose per-user application-data convention `data_root` applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    MacOs,
    Windows,
}

/// The parent folder that holds Emblem's world folders (`Emblem`, `Emblem (dev)`, ...):
///
/// - macOS: `<$HOME>/Library/Application Support`
/// - Windows: `<%LOCALAPPDATA%>` (non-roaming, so large WebView2 caches never roam; ADR-007)
///
/// Pure: reads environment variables only through `env` (pass `std::env::var_os` in real code, or
/// a closure in tests). Returns `None` when the required variable is missing or empty.
pub fn data_root(
    platform: Platform,
    mut env: impl FnMut(&str) -> Option<OsString>,
) -> Option<PathBuf> {
    match platform {
        Platform::MacOs => env("HOME").filter(|v| !v.is_empty()).map(|home| {
            PathBuf::from(home)
                .join("Library")
                .join("Application Support")
        }),
        Platform::Windows => env("LOCALAPPDATA")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from),
    }
}

/// The folder of the profile of `world` under `root` (`data_root`): `<root>/Emblem` for the real
/// world and `<root>/Emblem (<name>)` for a named one (R9: every test world has a folder of its
/// own, so a test run never opens the real profile).
pub fn profile_dir_in(root: &Path, world: &World) -> PathBuf {
    root.join(world.folder_name())
}

/// The folder of the profile of `world` under macOS `home`:
/// `<home>/Library/Application Support/Emblem` for the real world and `.../Emblem (<name>)` for a
/// named one (R9). Cross-platform callers use `data_root` + `profile_dir_in`.
pub fn profile_dir(home: &Path, world: &World) -> PathBuf {
    let root = home.join("Library").join("Application Support");
    profile_dir_in(&root, world)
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
    use crate::tables::{ICONS, VISITS};
    use emblem_domain::{IconKey, Png};
    use emblem_primitives::{Millis, SiteUrl};
    use emblem_testkit::FakeClock;
    use std::time::Duration;

    /// The bound of the timing test: 3 s in a debug build (where it takes about 1 s on a loaded
    /// machine), 1 s in a release build.
    const TIMING_BOUND: Duration = if cfg!(debug_assertions) {
        Duration::from_secs(3)
    } else {
        Duration::from_secs(1)
    };

    /// How many times the 10_000-row load the 30_000-row one may take (about 3 to 4: three times
    /// the rows, one sort, one prune). An O(rows x cap) load is thousands of times slower.
    const TIMING_RATIO: u32 = 15;

    #[test]
    fn a_session_with_a_tab_on_a_20_mib_address_is_still_written() {
        // F-3 / C-4: the hostile tab's address was copied whole into the document, which went over
        // the 16 MiB record limit, so no session was written for any tab while it was open.
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let mut b = Browser::new();
        b.open(1, "https://fine.test/page", "Fine", false).unwrap();
        b.open(2, "https://start.test/", "Hostile", false).unwrap();
        let huge = format!("https://hostile.test:8443/?{}", "a".repeat(20 << 20));
        let record = b
            .emit(emblem_domain::Event::TabNavigated {
                id: emblem_primitives::TabId(2),
                url: url(&huge),
            })
            .unwrap();
        store.write(|tx| tx.put(&record)).unwrap();
        let doc = store.load_session(&FakeClock::new(0)).unwrap().unwrap();
        let urls: Vec<_> = doc
            .tabs
            .iter()
            .map(|t| t.url.as_ref().map(SiteUrl::as_str))
            .collect();
        // The hostile tab comes back on its site, the other one on its page.
        assert_eq!(
            urls,
            [
                Some("https://fine.test/page"),
                Some("https://hostile.test:8443/")
            ]
        );
    }

    #[test]
    fn a_seeded_session_loads_back() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let tabs: Vec<(SiteUrl, String)> = (0..50)
            .map(|i| {
                (
                    url(&format!("http://127.0.0.1:9/page-a.html?n={i}")),
                    format!("A {i}"),
                )
            })
            .collect();
        store.seed_session_for_bench(&tabs, 0).unwrap();
        let doc = store.load_session(&FakeClock::new(0)).unwrap().unwrap();
        assert_eq!(doc.tabs.len(), 50);
        assert_eq!(doc.selected, Some(0));
        assert_eq!(doc.tabs[7].title, "A 7");
        assert_eq!(
            doc.tabs[49].url.as_ref().map(SiteUrl::as_str),
            Some("http://127.0.0.1:9/page-a.html?n=49")
        );
        // Nothing to seed writes nothing.
        let empty = tempfile::tempdir().unwrap();
        let store = Store::open(empty.path()).unwrap();
        store.seed_session_for_bench(&[], 0).unwrap();
        assert_eq!(store.load_session(&FakeClock::new(0)).unwrap(), None);
    }

    #[test]
    fn long_profile_path_falls_back_to_tmpdir() {
        let t1 = World::parse("t1").unwrap();
        let tmp = Path::new("/var/folders/ab/xyz/T");
        // A usual home: the socket is in the profile folder.
        let short = profile_dir(Path::new("/Users/me"), &t1);
        assert_eq!(
            script_socket_path(&short, &t1, tmp),
            Some(short.join("script.sock"))
        );
        // A home so long that the path would not fit in `sun_path`: the temporary folder.
        let long_home = PathBuf::from(format!("/Users/{}", "h".repeat(80)));
        let long = profile_dir(&long_home, &t1);
        assert!(long.join("script.sock").as_os_str().len() > MAX_SOCKET_PATH);
        assert_eq!(
            script_socket_path(&long, &t1, tmp),
            Some(tmp.join("emblem-t1.sock"))
        );
        assert_eq!(
            script_socket_path(&profile_dir(&long_home, &World::Real), &World::Real, tmp),
            Some(tmp.join("emblem.sock"))
        );
        // Exactly at the limit still fits; one byte more does not.
        let at_limit = PathBuf::from(format!("/{}", "d".repeat(MAX_SOCKET_PATH - 13)));
        assert_eq!(
            at_limit.join("script.sock").as_os_str().len(),
            MAX_SOCKET_PATH
        );
        assert_eq!(
            script_socket_path(&at_limit, &t1, tmp),
            Some(at_limit.join("script.sock"))
        );
        let over = PathBuf::from(format!("/{}", "d".repeat(MAX_SOCKET_PATH - 12)));
        assert_eq!(
            script_socket_path(&over, &t1, tmp),
            Some(tmp.join("emblem-t1.sock"))
        );
        // Neither fits: no socket.
        let long_tmp = PathBuf::from(format!("/{}", "t".repeat(100)));
        assert_eq!(script_socket_path(&long, &t1, &long_tmp), None);
    }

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
        assert!(store.load_history(&FakeClock::new(0)).unwrap().is_empty());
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
    fn data_root_picks_platform_folder_from_env() {
        let env = |pairs: &[(&str, &str)]| {
            let map: BTreeMap<String, OsString> = pairs
                .iter()
                .map(|(k, v)| ((*k).to_owned(), OsString::from(v)))
                .collect();
            move |key: &str| map.get(key).cloned()
        };

        // macOS reads `$HOME` and appends `Library/Application Support`.
        assert_eq!(
            data_root(Platform::MacOs, env(&[("HOME", "/Users/me")])),
            Some(
                Path::new("/Users/me")
                    .join("Library")
                    .join("Application Support")
            )
        );
        // Empty or missing `HOME` returns `None`, even when `LOCALAPPDATA` is set.
        assert_eq!(
            data_root(
                Platform::MacOs,
                env(&[("HOME", ""), ("LOCALAPPDATA", r"C:\Users\me\AppData\Local")])
            ),
            None
        );
        assert_eq!(
            data_root(
                Platform::MacOs,
                env(&[("LOCALAPPDATA", r"C:\Users\me\AppData\Local")])
            ),
            None
        );

        // Windows reads `%LOCALAPPDATA%` (non-roaming).
        assert_eq!(
            data_root(
                Platform::Windows,
                env(&[("LOCALAPPDATA", r"C:\Users\me\AppData\Local")])
            ),
            Some(PathBuf::from(r"C:\Users\me\AppData\Local"))
        );
        // Empty or missing `LOCALAPPDATA` returns `None` and never falls back to roaming
        // `APPDATA` or Unix `HOME`.
        assert_eq!(
            data_root(
                Platform::Windows,
                env(&[
                    ("LOCALAPPDATA", ""),
                    ("APPDATA", r"C:\Users\me\AppData\Roaming"),
                    ("HOME", "/Users/me"),
                ])
            ),
            None
        );
        assert_eq!(
            data_root(
                Platform::Windows,
                env(&[
                    ("APPDATA", r"C:\Users\me\AppData\Roaming"),
                    ("HOME", "/Users/me"),
                ])
            ),
            None
        );
    }

    #[test]
    fn profile_dir_in_joins_world_folder_under_data_root() {
        let win_root = data_root(Platform::Windows, |key| {
            (key == "LOCALAPPDATA").then(|| OsString::from(r"C:\Users\me\AppData\Local"))
        })
        .unwrap();
        let dev = World::parse("dev").unwrap();
        let t1 = World::parse("t1").unwrap();

        let real = profile_dir_in(&win_root, &World::Real);
        assert_eq!(real, win_root.join("Emblem"));
        assert_eq!(
            profile_dir_in(&win_root, &dev),
            win_root.join("Emblem (dev)")
        );
        assert_eq!(profile_dir_in(&win_root, &t1), win_root.join("Emblem (t1)"));
        assert_ne!(real, profile_dir_in(&win_root, &dev));
        assert_ne!(
            profile_dir_in(&win_root, &dev),
            profile_dir_in(&win_root, &t1)
        );

        // Existing `profile_dir(home, world)` agrees with `data_root(MacOs)` + `profile_dir_in`.
        let home = Path::new("/Users/someone");
        let mac_root = data_root(Platform::MacOs, |key| {
            (key == "HOME").then(|| home.as_os_str().to_owned())
        })
        .unwrap();
        for w in [&World::Real, &dev, &t1] {
            assert_eq!(profile_dir(home, w), profile_dir_in(&mac_root, w));
        }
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
        // Bad rows are not in the history: not JSON, a missing field, a scheme that is not
        // allowed, an `about:` page.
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

        let h = store.load_history(&FakeClock::new(0)).unwrap();
        assert_eq!(h.len(), 2, "{h:?}");
        let a = h.get(&url("https://a.test/")).unwrap();
        assert_eq!((a.count, a.last, a.title.as_str()), (7, Millis(700), "A"));
        let b = h.get(&url("https://b.test/x")).unwrap();
        assert_eq!((b.count, b.last, b.title.as_str()), (2, Millis(200), "B"));
        assert!(h.entries.contains_key("https://b.test/x"));
        let dump = format!("{h:?}{}", serde_json::to_string(&h).unwrap());
        assert!(!dump.contains("s3cret"), "{dump}");
        // The table is made to match what was loaded: the bad rows are gone, and the row with
        // the password is replaced by the same page under its clean key (nothing of the
        // password is left in any row). Nothing is quarantined: only an oversized row is.
        assert_eq!(
            store.raw_keys(VISITS),
            ["https://a.test/", "https://b.test/x"]
        );
        let clean = store.raw_get(VISITS, "https://b.test/x").unwrap();
        assert!(!String::from_utf8(clean).unwrap().contains("s3cret"));
        assert!(store.raw_keys(tables::QUARANTINE).is_empty());
        // And a second load gives the same history.
        assert_eq!(store.load_history(&FakeClock::new(0)).unwrap(), h);
    }

    /// Writes `count` visit rows, `https://site<i>.test/`, in one transaction: page `i` was last
    /// visited at `first_last + i` and once.
    fn put_visit_rows(store: &Store, count: usize, first_last: usize) {
        let txn = store.db.begin_write().unwrap();
        {
            let mut t = txn.open_table(VISITS).unwrap();
            for i in 0..count {
                let page = format!("https://site{i}.test/");
                let row = format!(
                    r#"{{"url":"{page}","title":"t","count":1,"last":{}}}"#,
                    first_last + i
                );
                t.insert(page.as_str(), row.as_bytes()).unwrap();
            }
        }
        txn.commit().unwrap();
    }

    #[test]
    fn load_history_applies_the_cap_again() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let cap = emblem_domain::history::HISTORY_CAP;
        // One more page than the history keeps (a store that ran with an older, larger cap, or
        // a file that was written by hand). Page 0 is the oldest and has the lowest score.
        put_visit_rows(&store, cap + 1, 1_000);
        let h = store.load_history(&FakeClock::new(0)).unwrap();
        assert_eq!(h.len(), cap);
        assert!(h.get(&url("https://site0.test/")).is_none());
        assert!(h.get(&url(&format!("https://site{cap}.test/"))).is_some());
    }

    #[test]
    fn load_history_prunes_evicted_rows() {
        let dir = tempfile::tempdir().unwrap();
        let cap = emblem_domain::history::HISTORY_CAP;
        let extra = 50;
        {
            let store = Store::open(dir.path()).unwrap();
            put_visit_rows(&store, cap + extra, 1_000);
            assert_eq!(store.raw_keys(VISITS).len(), cap + extra);
            let h = store.load_history(&FakeClock::new(20_000)).unwrap();
            assert_eq!(h.len(), cap);
        }
        // Reopened: the table holds the cap and no more, and what is left is the newest pages
        // (the `extra` oldest, which have the lowest score, are the ones that went).
        let store = Store::open(dir.path()).unwrap();
        let keys = store.raw_keys(VISITS);
        assert_eq!(keys.len(), cap);
        for gone in 0..extra {
            let page = format!("https://site{gone}.test/");
            assert!(!keys.contains(&page), "{page} is still in the table");
        }
        for kept in [extra, extra + 1, cap + extra - 1] {
            let page = format!("https://site{kept}.test/");
            assert!(keys.contains(&page), "{page} is not in the table");
        }
        // The next load finds the same history, and a load of a table that matches the history
        // writes nothing: with every write made to fail, it still succeeds.
        let first = store.load_history(&FakeClock::new(20_000)).unwrap();
        store
            .fail_writes
            .store(1, std::sync::atomic::Ordering::Relaxed);
        let second = store.load_history(&FakeClock::new(20_000)).unwrap();
        assert_eq!(first, second);
        assert_eq!(first.len(), cap);
    }

    #[test]
    fn the_score_decides_what_the_cap_keeps_not_the_row_order_or_the_age_alone() {
        // 10_001 rows. Page 0 is the oldest but was visited 50 times, so it outranks pages that
        // were visited once and are newer; the page that goes is a once-visited one.
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let cap = emblem_domain::history::HISTORY_CAP;
        put_visit_rows(&store, cap + 1, 1_000);
        store.raw_put(
            VISITS,
            "https://site0.test/",
            br#"{"url":"https://site0.test/","title":"fav","count":50,"last":1000}"#,
        );
        let h = store.load_history(&FakeClock::new(20_000)).unwrap();
        assert_eq!(h.len(), cap);
        let fav = h.get(&url("https://site0.test/")).unwrap();
        assert_eq!((fav.count, fav.title.as_str()), (50, "fav"));
        // Page 1 is the oldest of the once-visited pages.
        assert!(h.get(&url("https://site1.test/")).is_none());
        assert!(h.get(&url(&format!("https://site{cap}.test/"))).is_some());
        assert!(
            !store
                .raw_keys(VISITS)
                .contains(&"https://site1.test/".to_owned())
        );
    }

    /// The icon record of `key` for a normal tab on that site, as the engine would build it.
    fn icon_record(site: &str, at: u64) -> Persisted<Record> {
        let mut b = Browser::new();
        b.open(1, site, "", false).unwrap();
        b.emit(emblem_domain::Event::IconStored {
            tab: emblem_primitives::TabId(1),
            key: IconKey::of(&url(site)).unwrap(),
            png: emblem_testkit::png_1x1().unwrap(),
            at: Millis(at),
        })
        .unwrap()
    }

    #[test]
    fn icon_persisted_and_restored() {
        let dir = tempfile::tempdir().unwrap();
        {
            let store = Store::open(dir.path()).unwrap();
            store
                .write(|tx| {
                    tx.put(&icon_record("https://a.test/x", 5))?;
                    tx.put(&icon_record("http://a.test:8080/", 6))
                })
                .unwrap();
        }
        // A bench tab's icon has no record at all (R4).
        let mut b = Browser::new();
        let mut bench = emblem_domain::Tab::new(emblem_primitives::TabId(1), Millis(0));
        bench.origin = emblem_domain::TabOrigin::Bench;
        bench.url = Some(url("https://bench.test/"));
        assert_eq!(b.emit(emblem_domain::Event::TabOpened(bench)), None);
        let bench_icon = emblem_domain::Event::IconStored {
            tab: emblem_primitives::TabId(1),
            key: IconKey::of(&url("https://bench.test/")).unwrap(),
            png: emblem_testkit::png_1x1().unwrap(),
            at: Millis(1),
        };
        assert_eq!(b.emit(bench_icon), None);

        // Reopened: both icons come back, each under its own key (the port is part of it).
        let store = Store::open(dir.path()).unwrap();
        let icons = store
            .load_icons(&FakeClock::new(10), &History::default())
            .unwrap();
        let keys: Vec<&str> = icons.keys().map(IconKey::as_str).collect();
        assert_eq!(keys, ["http://a.test:8080", "https://a.test:443"]);
        assert_eq!(
            icons.values().next().map(Png::bytes),
            Some(&emblem_testkit::PNG_1X1[..])
        );
        assert_eq!(
            store.raw_keys(ICONS),
            ["http://a.test:8080", "https://a.test:443"]
        );
    }

    #[test]
    fn load_icons_drops_bad_rows_and_quarantines_oversized_ones() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        store
            .write(|tx| tx.put(&icon_record("https://a.test/", 5)))
            .unwrap();
        let good = store.raw_get(ICONS, "https://a.test:443").unwrap();
        // Not JSON; not a PNG; a key that is not the canonical one; one byte past the row limit.
        store.raw_put(ICONS, "https://b.test:443", b"not json");
        store.raw_put(ICONS, "https://c.test:443", br#"{"png":"R0lGODlh","at":1}"#);
        store.raw_put(ICONS, "https://d.test", &good);
        let mut big = good.clone();
        big.resize(quarantine::MAX_ICON_ROW_BYTES + 1, b' ');
        store.raw_put(ICONS, "https://e.test:443", &big);

        let icons = store
            .load_icons(&FakeClock::new(77), &History::default())
            .unwrap();
        let keys: Vec<&str> = icons.keys().map(IconKey::as_str).collect();
        assert_eq!(keys, ["https://a.test:443"]);
        assert_eq!(store.raw_keys(ICONS), ["https://a.test:443"]);
        assert_eq!(store.raw_keys(tables::QUARANTINE), ["icon.oversized-77"]);
    }

    #[test]
    fn load_icons_keeps_the_most_recent_sites_up_to_the_cap() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let cap = emblem_domain::icons::ICON_CAP;
        let png = serde_json::to_string(&emblem_testkit::png_1x1().unwrap()).unwrap();
        {
            let txn = store.db.begin_write().unwrap();
            {
                let mut t = txn.open_table(ICONS).unwrap();
                for i in 0..cap + 5 {
                    let key = format!("https://site{i}.test:443");
                    let row = format!(r#"{{"png":{png},"at":{}}}"#, 100 + i);
                    t.insert(key.as_str(), row.as_bytes()).unwrap();
                }
            }
            txn.commit().unwrap();
        }
        // Sites 0 to 4 are the oldest by their row, but site 0 was visited last of all.
        let mut history = History::default();
        history.record(&url("https://site0.test/page"), "", Millis(1_000_000));
        let icons = store.load_icons(&FakeClock::new(0), &history).unwrap();
        assert_eq!(icons.len(), cap);
        let gone: Vec<String> = (1..=5)
            .map(|i| format!("https://site{i}.test:443"))
            .collect();
        for key in &gone {
            assert!(!icons.keys().any(|k| k.as_str() == key), "{key} kept");
        }
        assert!(icons.keys().any(|k| k.as_str() == "https://site0.test:443"));
        // The table was pruned to match.
        assert_eq!(store.raw_keys(ICONS).len(), cap);
    }

    #[test]
    fn load_icons_keeps_the_most_recent_sites_up_to_the_byte_budget() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let big = {
            let mut bytes = emblem_testkit::PNG_1X1.to_vec();
            bytes.resize(emblem_domain::icons::MAX_ICON_BYTES, 0);
            Png::from_png(bytes).unwrap()
        };
        let png = serde_json::to_string(&big).unwrap();
        // 200 sites of 64 KiB, 12.5 MiB in all: the budget holds 128 of them.
        {
            let txn = store.db.begin_write().unwrap();
            {
                let mut t = txn.open_table(ICONS).unwrap();
                for i in 0..200 {
                    let key = format!("https://site{i}.test:443");
                    let row = format!(r#"{{"png":{png},"at":{}}}"#, 100 + i);
                    t.insert(key.as_str(), row.as_bytes()).unwrap();
                }
            }
            txn.commit().unwrap();
        }
        let icons = store
            .load_icons(&FakeClock::new(0), &History::default())
            .unwrap();
        let kept = emblem_domain::icons::ICON_BYTES_BUDGET / emblem_domain::icons::MAX_ICON_BYTES;
        assert_eq!(icons.len(), kept);
        assert!(
            icons.values().map(|p| p.bytes().len()).sum::<usize>()
                <= emblem_domain::icons::ICON_BYTES_BUDGET
        );
        // The newest are the ones kept, and the table was pruned to match.
        assert!(
            icons
                .keys()
                .any(|k| k.as_str() == "https://site199.test:443")
        );
        assert!(!icons.keys().any(|k| k.as_str() == "https://site0.test:443"));
        assert_eq!(store.raw_keys(ICONS).len(), kept);
    }

    /// WA-9: `load_icons_ranked` gives the rows most recent first by the same rule that picks the ones
    /// kept (the later of the row's time and the last visit to the site; the larger key first on a
    /// tie), whether or not the table is over a limit.
    #[test]
    fn load_icons_ranked_gives_the_most_recent_first_under_the_cap_too() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let png = serde_json::to_string(&emblem_testkit::png_1x1().unwrap()).unwrap();
        {
            let txn = store.db.begin_write().unwrap();
            {
                let mut t = txn.open_table(ICONS).unwrap();
                // Row times: a 30, b 10, c 20, d 20 (a tie with c), e 5.
                for (site, at) in [("a", 30), ("b", 10), ("c", 20), ("d", 20), ("e", 5)] {
                    let key = format!("https://{site}.test:443");
                    let row = format!(r#"{{"png":{png},"at":{at}}}"#);
                    t.insert(key.as_str(), row.as_bytes()).unwrap();
                }
            }
            txn.commit().unwrap();
        }
        // `e` was visited last of all: the visit counts as use.
        let mut history = History::default();
        history.record(&url("https://e.test/page"), "", Millis(100));
        let ranked = store
            .load_icons_ranked(&FakeClock::new(0), &history)
            .unwrap();
        let order: Vec<&str> = ranked.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(
            order,
            [
                "https://e.test:443",
                "https://a.test:443",
                "https://d.test:443",
                "https://c.test:443",
                "https://b.test:443"
            ]
        );
        // The map form holds the same sites.
        let map = store.load_icons(&FakeClock::new(0), &history).unwrap();
        assert_eq!(map.len(), 5);
    }

    fn download_row(at: u64) -> Vec<u8> {
        serde_json::to_vec(&DownloadEntry {
            name: format!("f{at}.bin"),
            from: SiteUrl::parse("https://a.test/f.bin").ok(),
            path: format!("/d/f{at}.bin"),
            at: Millis(at),
            state: emblem_domain::DownloadState::Finished,
            done: 1,
            total: Some(1),
            private: false,
            no_pause: false,
            held: None,
        })
        .unwrap()
    }

    #[test]
    fn downloads_table_prunes_to_1000() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let cap = emblem_domain::downloads::DOWNLOAD_CAP;
        // Id n started at 10_000 - n: the largest ids are the oldest.
        for n in 1..=(u64::try_from(cap).unwrap() + 5) {
            let key = tables::download_key(DownloadId(n));
            store.raw_put(tables::DOWNLOADS, &key, &download_row(10_000 - n));
        }
        let rows = store.load_downloads(&FakeClock::new(0)).unwrap();
        assert_eq!(rows.len(), cap);
        assert!(rows.keys().all(|id| id.0 <= u64::try_from(cap).unwrap()));
        // The table was pruned to match, and stays so on the next load.
        assert_eq!(store.raw_keys(tables::DOWNLOADS).len(), cap);
        assert_eq!(store.load_downloads(&FakeClock::new(0)).unwrap().len(), cap);
    }

    #[test]
    fn load_downloads_drops_bad_rows_and_quarantines_oversized_ones() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let good = tables::download_key(DownloadId(1));
        store.raw_put(tables::DOWNLOADS, &good, &download_row(5));
        store.raw_put(tables::DOWNLOADS, "00000000000000000002", b"not json");
        store.raw_put(tables::DOWNLOADS, "x", &download_row(6));
        let mut big = download_row(7);
        big.resize(quarantine::MAX_DOWNLOAD_ROW_BYTES + 1, b' ');
        store.raw_put(tables::DOWNLOADS, "00000000000000000003", &big);
        let rows = store.load_downloads(&FakeClock::new(77)).unwrap();
        assert_eq!(rows.keys().map(|id| id.0).collect::<Vec<_>>(), [1]);
        assert_eq!(store.raw_keys(tables::DOWNLOADS), [good]);
        assert_eq!(
            store.raw_keys(tables::QUARANTINE),
            ["download.oversized-77"]
        );
    }

    #[test]
    fn a_download_row_is_written_replaced_and_removed() {
        use emblem_domain::{DownloadState, Event};
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let mut b = Browser::new();
        b.open(1, "https://a.test/", "A", false).unwrap();
        b.open(2, "https://private-marker.test/", "P", true);
        let entry: DownloadEntry = serde_json::from_slice(&download_row(5)).unwrap();
        let started = b
            .emit(Event::DownloadStarted {
                tab: emblem_primitives::TabId(1),
                id: DownloadId(4),
                entry: DownloadEntry {
                    state: DownloadState::Running,
                    ..entry.clone()
                },
            })
            .unwrap();
        // R4: a private tab's download has no record at all.
        let private = b.emit(Event::DownloadStarted {
            tab: emblem_primitives::TabId(2),
            id: DownloadId(5),
            entry: DownloadEntry {
                private: true,
                ..entry
            },
        });
        assert_eq!(private, None);
        let finished = b
            .emit(Event::DownloadChanged {
                id: DownloadId(4),
                state: DownloadState::Finished,
            })
            .unwrap();
        store
            .write(|tx| {
                tx.put(&started)?;
                tx.put(&finished)
            })
            .unwrap();
        let rows = store.load_downloads(&FakeClock::new(0)).unwrap();
        assert_eq!(rows[&DownloadId(4)].state, DownloadState::Finished);
        let removed = b
            .emit(Event::DownloadRemoved { id: DownloadId(4) })
            .unwrap();
        store.write(|tx| tx.put(&removed)).unwrap();
        assert!(store.load_downloads(&FakeClock::new(0)).unwrap().is_empty());
    }

    #[test]
    fn an_oversized_visit_row_is_quarantined() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let good = br#"{"url":"https://a.test/","title":"A","count":1,"last":5}"#;
        store.raw_put(VISITS, "https://a.test/", good);
        // A valid row padded with blanks to one byte over the limit, and another one.
        let mut big = good.to_vec();
        big.resize(quarantine::MAX_RECORD_BYTES + 1, b' ');
        store.raw_put(VISITS, "https://big.test/", &big);
        store.raw_put(VISITS, "https://bigger.test/", &big);

        let h = store.load_history(&FakeClock::new(4_242)).unwrap();
        assert_eq!(h.len(), 1);
        assert!(h.get(&url("https://a.test/")).is_some());
        // Both are set aside, whole, under `visit.oversized-<millis>` (the second with a
        // counter), and are out of the visits table.
        assert_eq!(
            store.raw_keys(tables::QUARANTINE),
            ["visit.oversized-4242", "visit.oversized-4242-2"]
        );
        for name in ["visit.oversized-4242", "visit.oversized-4242-2"] {
            let kept = store.raw_get(tables::QUARANTINE, name).unwrap();
            assert!(kept == big, "{name} is not the original bytes");
        }
        assert_eq!(store.raw_keys(VISITS), ["https://a.test/"]);
    }

    #[test]
    fn load_history_of_30k_rows_does_not_scale_with_rows_times_cap() {
        // A table that grew past the cap (before rows were pruned): 30_000 pages. Replaying
        // every row through `History::record` costs a pass over 10_000 entries for each row
        // past the cap, which was seconds in a release build. Taking the best 10_000 first and
        // replaying only those makes it one sort, plus the one-time prune. Two guards: an
        // absolute bound (`TIMING_BOUND`, several times what it takes), and a ratio to the
        // 10_000-row load that follows (`TIMING_RATIO`), which holds however fast or loaded the
        // machine is. Either fails an O(rows x cap) load by orders of magnitude.
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        put_visit_rows(&store, 30_000, 1_000);
        let clock = FakeClock::new(40_000);
        let start = std::time::Instant::now();
        let h = store.load_history(&clock).unwrap();
        let first = start.elapsed();
        assert_eq!(h.len(), emblem_domain::history::HISTORY_CAP);
        // The table is pruned now, so the next load has 10_000 rows to read and nothing to write.
        let start = std::time::Instant::now();
        let again = store.load_history(&clock).unwrap();
        let second = start.elapsed();
        assert_eq!(again, h);
        assert!(first < TIMING_BOUND, "{first:?}");
        assert!(second < TIMING_BOUND, "{second:?}");
        // The 10 ms floor keeps a very fast second load from making the ratio meaningless.
        let baseline = second.max(Duration::from_millis(10));
        assert!(
            first < baseline * TIMING_RATIO,
            "30k rows {first:?}, 10k rows {second:?}"
        );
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
