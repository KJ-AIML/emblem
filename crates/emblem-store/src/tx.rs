//! `ProfileTx`: one write transaction on one profile (ADR-003: profile isolation is the store's
//! type, as `TenantTx` was in Mesh). No store function takes anything else, and `redb` appears
//! nowhere in its public surface.

use emblem_domain::Png;
use emblem_primitives::Millis;
use redb::WriteTransaction;
use serde::{Deserialize, Serialize};

use crate::persisted::{Persisted, Record};
use crate::quarantine::MAX_RECORD_BYTES;
use crate::{StoreError, redb_err, tables};

/// A write transaction. `Store::write` makes one, runs a closure on it and commits when the
/// closure returns `Ok`; on `Err` nothing of it is kept.
pub struct ProfileTx {
    pub(crate) txn: WriteTransaction,
}

impl ProfileTx {
    /// Writes `record`: a session or the settings replace the one that was there, a visit
    /// replaces the row of its page, a download its row (or removes it). The value is JSON.
    ///
    /// It takes a `Persisted<Record>` and nothing else (R4). A record that would be over 16 MiB
    /// is refused with `StoreError::TooLarge` and nothing is written: the store does not write
    /// what it would set aside on the next read.
    pub fn put(&mut self, record: &Persisted<Record>) -> Result<(), StoreError> {
        let download_key;
        let (table, key, bytes) = match record.get() {
            Record::Download { id, entry } => {
                download_key = tables::download_key(*id);
                let Some(entry) = entry else {
                    let mut table = self.txn.open_table(tables::DOWNLOADS).map_err(redb_err)?;
                    table.remove(download_key.as_str()).map_err(redb_err)?;
                    return Ok(());
                };
                let bytes = encode(entry)?;
                // What the load would set aside is never written.
                if bytes.len() > crate::quarantine::MAX_DOWNLOAD_ROW_BYTES {
                    return Err(StoreError::TooLarge(bytes.len()));
                }
                (tables::DOWNLOADS, download_key.as_str(), bytes)
            }
            Record::Session(doc) => (tables::SESSION, tables::CURRENT, encode(doc)?),
            Record::Settings(settings) => (tables::SETTINGS, tables::CURRENT, encode(settings)?),
            Record::Visit { key, entry } => (tables::VISITS, key.as_str(), encode(entry)?),
            Record::Icon { site, png, at } => (
                tables::ICONS,
                site.as_str(),
                encode(&IconRow {
                    png: png.clone(),
                    at: *at,
                })?,
            ),
        };
        let mut table = self.txn.open_table(table).map_err(redb_err)?;
        table.insert(key, bytes.as_slice()).map_err(redb_err)?;
        Ok(())
    }
}

/// The value of a row of `icons`: the PNG (base64 on the wire, checked again when read) and when
/// it was fetched.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct IconRow {
    pub png: Png,
    pub at: Millis,
}

/// `value` as the JSON bytes the store keeps, refused when over `MAX_RECORD_BYTES`.
fn encode<T: Serialize>(value: &T) -> Result<Vec<u8>, StoreError> {
    let bytes = serde_json::to_vec(value).map_err(|e| StoreError::Io(format!("encode: {e}")))?;
    if bytes.len() > MAX_RECORD_BYTES {
        return Err(StoreError::TooLarge(bytes.len()));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;
    use crate::persisted::fixtures::*;
    use emblem_domain::{Event, SessionDoc};
    use emblem_testkit::FakeClock;

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        (dir, store)
    }

    #[test]
    fn a_session_round_trips() {
        let (_dir, store) = store();
        let mut b = Browser::new();
        b.open(1, "https://a.test/", "A", false).unwrap();
        let p = b.open(2, "https://b.test/", "B", false).unwrap();
        store.write(|tx| tx.put(&p)).unwrap();
        let loaded = store.load_session(&FakeClock::new(0)).unwrap().unwrap();
        assert_eq!(loaded, SessionDoc::capture(&b.state.strip));
        assert_eq!(loaded.tabs.len(), 2);
    }

    #[test]
    fn the_latest_session_replaces_the_one_before() {
        let (_dir, store) = store();
        store
            .write(|tx| {
                tx.put(&session_record("first"))?;
                tx.put(&session_record("second"))
            })
            .unwrap();
        let loaded = store.load_session(&FakeClock::new(0)).unwrap().unwrap();
        assert_eq!(loaded.tabs.len(), 1);
        assert_eq!(loaded.tabs[0].title, "second");
    }

    #[test]
    fn settings_round_trip() {
        let (_dir, store) = store();
        let mut b = Browser::new();
        let settings = emblem_blueprint::Settings {
            shield: !emblem_blueprint::Settings::default().shield,
            sleep_after_ms: 1234,
            ..emblem_blueprint::Settings::default()
        };
        let p = b.emit(Event::SettingsChanged(settings.clone())).unwrap();
        store.write(|tx| tx.put(&p)).unwrap();
        assert_eq!(store.load_settings(&FakeClock::new(0)).unwrap(), settings);
    }

    #[test]
    fn a_visit_round_trips_and_the_later_entry_replaces_the_earlier() {
        let (_dir, store) = store();
        let mut b = Browser::new();
        b.open(1, "https://a.test/", "A", false).unwrap();
        let one = b.visit(1, "https://example.com/x", "One", 10).unwrap();
        let two = b.visit(1, "https://example.com/x", "Two", 20).unwrap();
        store
            .write(|tx| {
                tx.put(&one)?;
                tx.put(&two)
            })
            .unwrap();
        let history = store.load_history(&FakeClock::new(0)).unwrap();
        assert_eq!(history.len(), 1);
        let e = history.get(&url("https://example.com/x")).unwrap();
        assert_eq!(
            (e.count, e.last, e.title.as_str()),
            (2, emblem_primitives::Millis(20), "Two")
        );
    }

    #[test]
    fn a_download_row_over_64_kib_is_refused() {
        let (_dir, store) = store();
        let mut b = Browser::new();
        b.open(1, "https://a.test/", "A", false).unwrap();
        let entry = emblem_domain::DownloadEntry {
            name: "n".repeat(70 * 1024),
            from: None,
            path: "/d/x".to_owned(),
            at: emblem_primitives::Millis(1),
            state: emblem_domain::DownloadState::Running,
            done: 0,
            total: None,
            private: false,
        };
        let p = b
            .emit(Event::DownloadStarted {
                tab: emblem_primitives::TabId(1),
                id: emblem_primitives::DownloadId(1),
                entry,
            })
            .unwrap();
        let err = store.write(|tx| tx.put(&p)).unwrap_err();
        assert!(matches!(err, StoreError::TooLarge(_)), "{err:?}");
        assert!(store.load_downloads(&FakeClock::new(0)).unwrap().is_empty());
    }

    #[test]
    fn an_error_in_the_closure_keeps_nothing() {
        let (_dir, store) = store();
        let result = store.write(|tx| {
            tx.put(&session_record("kept?"))?;
            Err(StoreError::Io("stop".to_owned()))
        });
        assert_eq!(result, Err(StoreError::Io("stop".to_owned())));
        assert_eq!(store.load_session(&FakeClock::new(0)).unwrap(), None);
    }

    #[test]
    fn a_record_over_16_mib_is_refused_and_nothing_is_written() {
        let (_dir, store) = store();
        let huge = "x".repeat(MAX_RECORD_BYTES + 1);
        let err = store
            .write(|tx| tx.put(&session_record(&huge)))
            .unwrap_err();
        assert!(
            matches!(err, StoreError::TooLarge(n) if n > MAX_RECORD_BYTES),
            "{err:?}"
        );
        assert_eq!(store.load_session(&FakeClock::new(0)).unwrap(), None);
    }
}
