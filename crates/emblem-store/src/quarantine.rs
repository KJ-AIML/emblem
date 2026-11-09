//! Quarantine: a record that cannot be read is set aside, not overwritten and not deleted.
//!
//! A session or a settings record that is unreadable (not JSON, not the right shape, from a
//! newer version) or over 16 MiB is moved, in one transaction, from its table to `quarantine`
//! under `<kind>.unreadable-<millis>`, and the load answers as if there had been none: no
//! session, default settings. A history row over 16 MiB is moved the same way, under
//! `visit.oversized-<millis>` (a history row that is merely unreadable is not kept: the
//! history is rebuilt from what can be read, see `Store::load_history`), and an icon row over
//! 128 KiB under `icon.oversized-<millis>` (`Store::load_icons`). The bytes stay in
//! `quarantine` until a person or a later tool decides what to do with them; nothing in the
//! store reads or removes them.

use emblem_primitives::Millis;
use redb::{ReadableTable, WriteTransaction};

use crate::tables::{self, Table};
use crate::{StoreError, redb_err};

/// The largest record the store reads (and writes): 16 MiB. A bigger one is quarantined without
/// being parsed, so a damaged or hostile file cannot make a load allocate without bound.
pub(crate) const MAX_RECORD_BYTES: usize = 16 * 1024 * 1024;

/// The largest row of `icons` the store reads: an icon is at most 64 KiB, 87,384 characters of
/// base64, so a row past 128 KiB is not one and is set aside unparsed.
pub(crate) const MAX_ICON_ROW_BYTES: usize = 128 * 1024;

/// The largest row of `downloads` the store reads: 64 KiB. A bigger one is set aside unparsed.
pub(crate) const MAX_DOWNLOAD_ROW_BYTES: usize = 64 * 1024;

/// The quarantine key for a download row over `MAX_DOWNLOAD_ROW_BYTES` set aside at `at`:
/// `download.oversized-1234`.
pub(crate) fn oversized_download_key(at: Millis) -> String {
    format!("download.oversized-{}", at.0)
}

/// The quarantine key for an icon row over `MAX_ICON_ROW_BYTES` set aside at `at`:
/// `icon.oversized-1234`.
pub(crate) fn oversized_icon_key(at: Millis) -> String {
    format!("icon.oversized-{}", at.0)
}

/// The quarantine key for a record of `kind` set aside at `at`: `session.unreadable-1234`.
pub(crate) fn key(kind: &str, at: Millis) -> String {
    format!("{kind}.unreadable-{}", at.0)
}

/// The quarantine key for a history row over `MAX_RECORD_BYTES` set aside at `at`:
/// `visit.oversized-1234`.
pub(crate) fn oversized_visit_key(at: Millis) -> String {
    format!("visit.oversized-{}", at.0)
}

/// `base`, or `base-2`, `base-3`, ... : the first name that is not a key of `quarantine` yet. Two
/// records set aside in one millisecond (a test with a clock that stands still) never overwrite
/// each other.
fn free_name(
    quarantine: &impl ReadableTable<&'static str, &'static [u8]>,
    base: &str,
) -> Result<String, StoreError> {
    let mut name = base.to_owned();
    let mut n = 1_u32;
    while quarantine.get(name.as_str()).map_err(redb_err)?.is_some() {
        n = n.saturating_add(1);
        name = format!("{base}-{n}");
    }
    Ok(name)
}

/// Moves the rows `keys` of `source` to the quarantine table, each under `base` (with a counter
/// when the name is taken), inside `txn`. A key that is not in `source` is ignored.
pub(crate) fn set_aside_rows(
    txn: &WriteTransaction,
    source: Table,
    keys: &[String],
    base: &str,
) -> Result<(), StoreError> {
    let mut source = txn.open_table(source).map_err(redb_err)?;
    let mut quarantine = txn.open_table(tables::QUARANTINE).map_err(redb_err)?;
    for key in keys {
        {
            let Some(stored) = source.get(key.as_str()).map_err(redb_err)? else {
                continue;
            };
            let name = free_name(&quarantine, base)?;
            quarantine
                .insert(name.as_str(), stored.value())
                .map_err(redb_err)?;
        }
        source.remove(key.as_str()).map_err(redb_err)?;
    }
    Ok(())
}

/// Reads the one row of `table` (`tables::CURRENT`) inside `txn`. A record that `parse` accepts
/// comes back as `Some`. One that is over `MAX_RECORD_BYTES` (`parse` is not run) or that
/// `parse` rejects is moved to the quarantine table under `key(kind, now)` and the answer is
/// `None`. The flag says whether a record was moved, so the caller knows to commit.
pub(crate) fn load_current<T>(
    txn: &WriteTransaction,
    table: Table,
    kind: &str,
    now: Millis,
    parse: impl FnOnce(&[u8]) -> Option<T>,
) -> Result<(Option<T>, bool), StoreError> {
    let mut source = txn.open_table(table).map_err(redb_err)?;
    let mut quarantine = txn.open_table(tables::QUARANTINE).map_err(redb_err)?;
    {
        let Some(stored) = source.get(tables::CURRENT).map_err(redb_err)? else {
            return Ok((None, false));
        };
        let bytes = stored.value();
        if bytes.len() <= MAX_RECORD_BYTES
            && let Some(value) = parse(bytes)
        {
            return Ok((Some(value), false));
        }
        // Unreadable or too big: set it aside whole.
        let name = free_name(&quarantine, &key(kind, now))?;
        quarantine.insert(name.as_str(), bytes).map_err(redb_err)?;
    }
    source.remove(tables::CURRENT).map_err(redb_err)?;
    Ok((None, true))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;
    use crate::persisted::fixtures::*;
    use crate::tables::{CURRENT, QUARANTINE, SESSION, SETTINGS};
    use emblem_blueprint::Settings;
    use emblem_domain::Event;
    use emblem_testkit::FakeClock;

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        (dir, store)
    }

    #[test]
    fn key_names_the_kind_and_the_time() {
        assert_eq!(key("session", Millis(1234)), "session.unreadable-1234");
        assert_eq!(key("settings", Millis(0)), "settings.unreadable-0");
    }

    #[test]
    fn store_quarantines_unreadable_record() {
        let (_dir, store) = store();
        let clock = FakeClock::new(1_234);
        let garbage: &[u8] = b"{ this is not a session";
        store.raw_put(SESSION, CURRENT, garbage);

        // The load answers "no session" and does not fail.
        assert_eq!(store.load_session(&clock).unwrap(), None);
        // The bytes are in quarantine, whole, under the key the ruling names.
        assert_eq!(store.raw_keys(QUARANTINE), ["session.unreadable-1234"]);
        assert_eq!(
            store
                .raw_get(QUARANTINE, "session.unreadable-1234")
                .as_deref(),
            Some(garbage)
        );
        // And gone from the session table, so the next start does not meet it again.
        assert_eq!(store.raw_get(SESSION, CURRENT), None);
        clock.advance(5);
        assert_eq!(store.load_session(&clock).unwrap(), None);
        assert_eq!(store.raw_keys(QUARANTINE), ["session.unreadable-1234"]);
    }

    #[test]
    fn a_session_from_a_newer_version_is_quarantined_too() {
        let (_dir, store) = store();
        let newer: &[u8] = br#"{"version":2,"tabs":[],"windows":[]}"#;
        store.raw_put(SESSION, CURRENT, newer);
        assert_eq!(store.load_session(&FakeClock::new(77)).unwrap(), None);
        assert_eq!(
            store
                .raw_get(QUARANTINE, "session.unreadable-77")
                .as_deref(),
            Some(newer)
        );
        assert_eq!(store.raw_get(SESSION, CURRENT), None);
    }

    #[test]
    fn a_readable_session_is_not_quarantined() {
        let (_dir, store) = store();
        store.write(|tx| tx.put(&session_record("fine"))).unwrap();
        let doc = store.load_session(&FakeClock::new(1)).unwrap().unwrap();
        assert_eq!(doc.tabs[0].title, "fine");
        assert!(store.raw_keys(QUARANTINE).is_empty());
        // And it is still there for the next load.
        assert!(store.load_session(&FakeClock::new(2)).unwrap().is_some());
    }

    #[test]
    fn no_session_is_not_an_error() {
        let (_dir, store) = store();
        assert_eq!(store.load_session(&FakeClock::new(1)).unwrap(), None);
        assert!(store.raw_keys(QUARANTINE).is_empty());
    }

    #[test]
    fn settings_unreadable_is_quarantined() {
        let (_dir, store) = store();
        let clock = FakeClock::new(9_000);
        // A JSON array is not a settings object.
        let bad: &[u8] = b"[1, 2, 3]";
        store.raw_put(SETTINGS, CURRENT, bad);

        // Defaults come back, and the original bytes stay in quarantine.
        assert_eq!(store.load_settings(&clock).unwrap(), Settings::default());
        assert_eq!(
            store
                .raw_get(QUARANTINE, "settings.unreadable-9000")
                .as_deref(),
            Some(bad)
        );
        // Loading did not write the defaults over anything.
        assert_eq!(store.raw_get(SETTINGS, CURRENT), None);

        // Only a new Settings record is written next, and the quarantined bytes outlive it.
        let changed = Settings {
            shield: !Settings::default().shield,
            ..Settings::default()
        };
        let p = Browser::new()
            .emit(Event::SettingsChanged(changed.clone()))
            .unwrap();
        store.write(|tx| tx.put(&p)).unwrap();
        assert_eq!(store.load_settings(&clock).unwrap(), changed);
        assert_eq!(
            store
                .raw_get(QUARANTINE, "settings.unreadable-9000")
                .as_deref(),
            Some(bad)
        );
    }

    #[test]
    fn settings_that_are_only_partly_readable_are_kept_not_quarantined() {
        // `Settings` reads each field on its own: a bad field takes its default and the record
        // stays. Only a value that is not an object is unreadable.
        let (_dir, store) = store();
        store.raw_put(
            SETTINGS,
            CURRENT,
            br#"{"sleep_after_ms": 4242, "shield": "maybe"}"#,
        );
        let s = store.load_settings(&FakeClock::new(1)).unwrap();
        assert_eq!(s.sleep_after_ms, 4242);
        assert_eq!(s.shield, Settings::default().shield);
        assert!(store.raw_keys(QUARANTINE).is_empty());
    }

    #[test]
    fn no_settings_means_defaults_and_no_quarantine() {
        let (_dir, store) = store();
        assert_eq!(
            store.load_settings(&FakeClock::new(1)).unwrap(),
            Settings::default()
        );
        assert!(store.raw_keys(QUARANTINE).is_empty());
    }

    #[test]
    fn oversized_record_is_quarantined() {
        let (_dir, store) = store();
        let clock = FakeClock::new(55);

        // A valid session, padded with blanks to one byte over the limit: it is the size that
        // sets it aside, not what is in it.
        let mut big = br#"{"version":1,"tabs":[]}"#.to_vec();
        big.resize(MAX_RECORD_BYTES + 1, b' ');
        store.raw_put(SESSION, CURRENT, &big);
        assert_eq!(store.load_session(&clock).unwrap(), None);
        let kept = store.raw_get(QUARANTINE, "session.unreadable-55").unwrap();
        assert_eq!(kept.len(), MAX_RECORD_BYTES + 1);
        assert!(kept == big);
        assert_eq!(store.raw_get(SESSION, CURRENT), None);

        // The same for settings.
        let mut big = br#"{"shield":true}"#.to_vec();
        big.resize(MAX_RECORD_BYTES + 1, b' ');
        store.raw_put(SETTINGS, CURRENT, &big);
        assert_eq!(store.load_settings(&clock).unwrap(), Settings::default());
        assert_eq!(
            store
                .raw_get(QUARANTINE, "settings.unreadable-55")
                .map(|b| b.len()),
            Some(MAX_RECORD_BYTES + 1)
        );
        assert_eq!(store.raw_get(SETTINGS, CURRENT), None);
    }

    #[test]
    fn a_record_of_exactly_16_mib_is_still_read() {
        let (_dir, store) = store();
        let mut exact = br#"{"version":1,"tabs":[]}"#.to_vec();
        exact.resize(MAX_RECORD_BYTES, b' ');
        store.raw_put(SESSION, CURRENT, &exact);
        let doc = store.load_session(&FakeClock::new(1)).unwrap().unwrap();
        assert!(doc.tabs.is_empty());
        assert!(store.raw_keys(QUARANTINE).is_empty());
    }

    #[test]
    fn two_records_set_aside_in_the_same_millisecond_do_not_overwrite_each_other() {
        let (_dir, store) = store();
        let clock = FakeClock::new(500);
        store.raw_put(SESSION, CURRENT, b"first");
        assert_eq!(store.load_session(&clock).unwrap(), None);
        store.raw_put(SESSION, CURRENT, b"second");
        assert_eq!(store.load_session(&clock).unwrap(), None);
        assert_eq!(
            store
                .raw_get(QUARANTINE, "session.unreadable-500")
                .as_deref(),
            Some(&b"first"[..])
        );
        assert_eq!(
            store
                .raw_get(QUARANTINE, "session.unreadable-500-2")
                .as_deref(),
            Some(&b"second"[..])
        );
    }
}
