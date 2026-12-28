//! `ProfileTx`: one write transaction on one profile (ADR-003: profile isolation is the store's
//! type, as `TenantTx` was in Mesh). No store function takes anything else, and `redb` appears
//! nowhere in its public surface.

use std::collections::BTreeSet;

use emblem_domain::history::Entry;
use emblem_domain::{IconKey, Png};
use emblem_primitives::Millis;
use redb::{ReadableTable, WriteTransaction};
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
    /// Writes `record`: a session, the settings, the bookmarks, the spaces or the profiles replace the one that was there, a visit
    /// replaces the row of its page, a download its row (or removes it). The value is JSON.
    ///
    /// It takes a `Persisted<Record>` and nothing else (R4). A record that would be over 16 MiB
    /// is refused with `StoreError::TooLarge` and nothing is written: the store does not write
    /// what it would set aside on the next read (a download row's cap is 64 KiB, a Curtain row's
    /// 256 KiB, the bookmarks document's 4 MiB).
    pub fn put(&mut self, record: &Persisted<Record>) -> Result<(), StoreError> {
        let download_key;
        let (table, key, bytes) = match record.get() {
            // The rows of `evicted` are the writer's to delete (`remove_downloads`), as for icons.
            Record::Download { id, entry, .. } => {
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
            Record::CurtainHost { host, rules } => {
                // A host the reader would not take (`curtain::valid_host`) is not written.
                if !emblem_domain::curtain::valid_host(host) {
                    return Err(StoreError::Io(format!("curtain: {host:?} is not a host")));
                }
                let mut table = self.txn.open_table(tables::CURTAIN).map_err(redb_err)?;
                // The last rule of a host went: its row goes.
                if rules.is_empty() {
                    table.remove(host.as_str()).map_err(redb_err)?;
                    return Ok(());
                }
                // What the load would set aside is never written.
                let Some(bytes) = emblem_domain::curtain::encode_row(rules) else {
                    let size = serde_json::to_vec(rules).map_or(usize::MAX, |b| b.len());
                    return Err(StoreError::TooLarge(size));
                };
                table
                    .insert(host.as_str(), bytes.as_slice())
                    .map_err(redb_err)?;
                return Ok(());
            }
            Record::SiteZoom { host, level } => {
                let Some(level) = level else {
                    let mut table = self.txn.open_table(tables::ZOOM).map_err(redb_err)?;
                    table.remove(host.as_str()).map_err(redb_err)?;
                    return Ok(());
                };
                let bytes = emblem_domain::zoom::encode_row(*level)
                    .map_err(|e| StoreError::Io(format!("encode: {e}")))?;
                (tables::ZOOM, host.as_str(), bytes)
            }
            Record::SiteZoomsCleared => return self.clear_zoom(),
            Record::VisitRemoved { key } => {
                let mut table = self.txn.open_table(tables::VISITS).map_err(redb_err)?;
                table.remove(key.as_str()).map_err(redb_err)?;
                return Ok(());
            }
            Record::HistoryCleared { since } => return self.clear_history(*since),
            Record::Bookmarks(tree) => {
                let bytes = encode(tree)?;
                // What the load would set aside is never written.
                if bytes.len() > crate::quarantine::MAX_BOOKMARKS_BYTES {
                    return Err(StoreError::TooLarge(bytes.len()));
                }
                (tables::BOOKMARKS, tables::CURRENT, bytes)
            }
            Record::Session(doc) => (tables::SESSION, tables::CURRENT, encode(doc)?),
            Record::Spaces(doc) => (tables::SPACES, tables::CURRENT, encode(doc)?),
            Record::Profiles(doc) => (tables::PROFILES, tables::CURRENT, encode(doc)?),
            Record::VaultNever(doc) => (tables::VAULT_NEVER, tables::CURRENT, encode(doc)?),
            Record::Settings(settings) => (tables::SETTINGS, tables::CURRENT, encode(settings)?),
            Record::Visit { key, entry } => (tables::VISITS, key.as_str(), encode(entry)?),
            // The rows of `evicted` are the writer's to delete (`remove_icons`): a later icon of
            // one of those sites in the same window must not be deleted by this record.
            Record::Icon { site, png, at, .. } => (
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

impl ProfileTx {
    /// Deletes what a clear of the history from `since` on (`Record::HistoryCleared`) takes, in
    /// this transaction; the file is compacted afterwards (`Store::clear_history`).
    ///
    /// - `visits`: the rows of the pages last visited at or after `since`, and the rows that are
    ///   not a history entry (unreadable, or over 16 MiB), which the next load would set aside
    ///   or drop anyway.
    /// - `quarantine`: the rows of kind `visit.*`, `session.*` and `download.*` (their bytes hold
    ///   addresses) set aside at or after `since` (the number in the key; a key with none counts
    ///   only for a clear of everything). `settings.*` rows stay.
    /// - `icons`: the rows of every site that no page left in `visits` is on (for everything, all
    ///   of them).
    /// - `downloads`: the `from` of the rows that started at or after `since` (a row that cannot
    ///   be read is deleted: it may hold the address).
    /// - `since` 0 (everything): also the `icon.*` rows of the quarantine (images of sites
    ///   visited, whatever their age).
    pub(crate) fn clear_history(&mut self, since: Millis) -> Result<(), StoreError> {
        let all = since == Millis(0);
        let mut doomed: Vec<String> = Vec::new();
        // The sites of the pages that are left: an icon stays only for one of them.
        let mut surviving: BTreeSet<IconKey> = BTreeSet::new();
        {
            let mut visits = self.txn.open_table(tables::VISITS).map_err(redb_err)?;
            for row in visits.iter().map_err(redb_err)? {
                let (key, value) = row.map_err(redb_err)?;
                let bytes = value.value();
                let entry = (!all && bytes.len() <= MAX_RECORD_BYTES)
                    .then(|| serde_json::from_slice::<Entry>(bytes).ok())
                    .flatten();
                match entry {
                    Some(e) if e.last < since => {
                        surviving.extend(IconKey::of(&e.url));
                    }
                    _ => doomed.push(key.value().to_owned()),
                }
            }
            for key in &doomed {
                visits.remove(key.as_str()).map_err(redb_err)?;
            }
        }
        doomed.clear();
        {
            let mut quarantine = self.txn.open_table(tables::QUARANTINE).map_err(redb_err)?;
            for row in quarantine.iter().map_err(redb_err)? {
                let (key, _) = row.map_err(redb_err)?;
                if quarantined_since(key.value(), since) {
                    doomed.push(key.value().to_owned());
                }
            }
            for key in &doomed {
                quarantine.remove(key.as_str()).map_err(redb_err)?;
            }
        }
        self.drop_icons_except(&surviving)?;
        self.forget_download_origins(since)?;
        Ok(())
    }

    /// Deletes the `icons` rows of `sites` (the icons the state dropped for room); a site with
    /// no row is skipped.
    pub(crate) fn remove_icons<'a>(
        &mut self,
        sites: impl IntoIterator<Item = &'a IconKey>,
    ) -> Result<(), StoreError> {
        let mut icons = self.txn.open_table(tables::ICONS).map_err(redb_err)?;
        for site in sites {
            icons.remove(site.as_str()).map_err(redb_err)?;
        }
        Ok(())
    }

    /// Deletes the `downloads` rows of `ids` (the downloads the state dropped for room); an id with
    /// no row is skipped.
    pub(crate) fn remove_downloads<'a>(
        &mut self,
        ids: impl IntoIterator<Item = &'a emblem_primitives::DownloadId>,
    ) -> Result<(), StoreError> {
        let mut table = self.txn.open_table(tables::DOWNLOADS).map_err(redb_err)?;
        for id in ids {
            table
                .remove(tables::download_key(*id).as_str())
                .map_err(redb_err)?;
        }
        Ok(())
    }

    /// Deletes every `icons` row whose site is not in `keep`.
    fn drop_icons_except(&mut self, keep: &BTreeSet<IconKey>) -> Result<(), StoreError> {
        let mut icons = self.txn.open_table(tables::ICONS).map_err(redb_err)?;
        let keys: Vec<String> = icons
            .iter()
            .map_err(redb_err)?
            .filter_map(|row| row.ok().map(|(key, _)| key.value().to_owned()))
            .filter(|key| !IconKey::parse(key).is_some_and(|site| keep.contains(&site)))
            .collect();
        for key in keys {
            icons.remove(key.as_str()).map_err(redb_err)?;
        }
        Ok(())
    }

    /// Every row of `downloads` that started at or after `since` with `from` null; a row that is
    /// not a JSON object is deleted.
    fn forget_download_origins(&mut self, since: Millis) -> Result<(), StoreError> {
        let mut table = self.txn.open_table(tables::DOWNLOADS).map_err(redb_err)?;
        let mut rewrite: Vec<(String, Vec<u8>)> = Vec::new();
        let mut delete: Vec<String> = Vec::new();
        for row in table.iter().map_err(redb_err)? {
            let (key, value) = row.map_err(redb_err)?;
            let key = key.value().to_owned();
            let bytes = value.value();
            let parsed = (bytes.len() <= MAX_RECORD_BYTES)
                .then(|| serde_json::from_slice::<serde_json::Value>(bytes).ok())
                .flatten();
            match parsed {
                Some(mut row) if row.is_object() => {
                    // A row with no readable start time is taken to be in the range.
                    let started = row
                        .get("at")
                        .and_then(serde_json::Value::as_u64)
                        .map_or(Millis(u64::MAX), Millis);
                    if started >= since
                        && let Some(from) = row.get_mut("from")
                        && !from.is_null()
                    {
                        *from = serde_json::Value::Null;
                        let bytes = serde_json::to_vec(&row)
                            .map_err(|e| StoreError::Io(format!("encode: {e}")))?;
                        rewrite.push((key, bytes));
                    }
                }
                _ => delete.push(key),
            }
        }
        for (key, bytes) in &rewrite {
            table
                .insert(key.as_str(), bytes.as_slice())
                .map_err(redb_err)?;
        }
        for key in &delete {
            table.remove(key.as_str()).map_err(redb_err)?;
        }
        Ok(())
    }
}

/// Does the quarantine row `key` hold addresses (`visit.*`, `session.*`, `download.*`; `icon.*`,
/// the pictures of sites, for a clear of everything) and was it set aside at or after `since`? The time is the number after the first `-` (`visit.oversized-
/// 1234`, `session.unreadable-1234-2`); a key without one counts only for `since` 0.
fn quarantined_since(key: &str, since: Millis) -> bool {
    let Some((kind, rest)) = key.split_once('.') else {
        return false;
    };
    // `icon.*` rows are pictures of sites the person visited: they go only with everything, as
    // the icons themselves do. `settings.*` rows are not history.
    let only_with_everything = kind == "icon";
    if !matches!(kind, "visit" | "session" | "download" | "icon")
        || (only_with_everything && since != Millis(0))
    {
        return false;
    }
    let at = rest
        .split_once('-')
        .and_then(|(_, tail)| tail.split('-').next())
        .and_then(|digits| digits.parse::<u64>().ok());
    match at {
        Some(at) => at >= since.0,
        None => since == Millis(0),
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
    use emblem_primitives::Millis;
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
    fn bookmarks_round_trip_and_the_latest_replaces_the_one_before() {
        let (_dir, store) = store();
        store
            .write(|tx| {
                tx.put(&bookmarks_record("first"))?;
                tx.put(&bookmarks_record("second"))
            })
            .unwrap();
        let tree = store.load_bookmarks(&FakeClock::new(0)).unwrap();
        let titles: Vec<&str> = tree.links().map(|(_, title, _)| title).collect();
        assert_eq!(titles, ["second"]);
        // Written under the `current` key of its own table, as JSON.
        let bytes = store.raw_get(crate::tables::BOOKMARKS, "current").unwrap();
        assert_eq!(
            serde_json::from_slice::<emblem_domain::BookmarkTree>(&bytes).unwrap(),
            tree
        );
    }

    #[test]
    fn a_bookmarks_document_over_4_mib_is_refused_and_the_old_one_stays() {
        let (_dir, store) = store();
        store.write(|tx| tx.put(&bookmarks_record("kept"))).unwrap();
        // 20 titles of 300 characters are a few KB; many folders with long addresses are not.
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
        let p = b.emit(Event::BookmarksChanged(Box::new(tree))).unwrap();
        let err = store.write(|tx| tx.put(&p)).unwrap_err();
        assert!(
            matches!(err, StoreError::TooLarge(n) if n > crate::quarantine::MAX_BOOKMARKS_BYTES),
            "{err:?}"
        );
        // What was there is still there, and nothing was set aside.
        let tree = store.load_bookmarks(&FakeClock::new(0)).unwrap();
        assert_eq!(tree.links().count(), 1);
        assert!(store.raw_keys(crate::tables::QUARANTINE).is_empty());
    }

    #[test]
    fn clear_history_keeps_bookmarks_and_their_quarantine_rows() {
        let (_dir, mut store) = store();
        store.write(|tx| tx.put(&bookmarks_record("mine"))).unwrap();
        // Rows a clear takes, and the one it must not: an unreadable bookmarks document is the
        // person's, not history.
        let q = crate::tables::QUARANTINE;
        store.raw_put(q, "bookmarks.unreadable-5", b"{ kept }");
        store.raw_put(q, "bookmarks.unreadable-5-2", b"{ kept too }");
        store.raw_put(q, "bookmarks.repaired-5", b"{ and this }");
        store.raw_put(q, "session.unreadable-5", b"{ gone }");
        store.raw_put(q, "visit.oversized-5", b"gone");
        store
            .write(|tx| tx.put(&visit_record("https://a.test/", "A", 10)))
            .unwrap();

        store.clear_history(Millis(0)).unwrap();

        assert_eq!(store.load_history(&FakeClock::new(0)).unwrap().len(), 0);
        let tree = store.load_bookmarks(&FakeClock::new(0)).unwrap();
        assert_eq!(tree.links().count(), 1);
        assert_eq!(
            store.raw_keys(q),
            [
                "bookmarks.repaired-5",
                "bookmarks.unreadable-5",
                "bookmarks.unreadable-5-2"
            ]
        );
        // A clear from a time on is the same.
        store.clear_history(Millis(3)).unwrap();
        assert_eq!(store.raw_keys(q).len(), 3);
        assert_eq!(
            store
                .load_bookmarks(&FakeClock::new(0))
                .unwrap()
                .links()
                .count(),
            1
        );
    }

    #[test]
    fn blank_title_long_url_survives_restart() {
        // A bookmark with no title and an address as long as one may be: the title is the address,
        // cut to the title limit. Before it was cut, the document written was one the next launch
        // could not read, and every bookmark went with it.
        let dir = tempfile::tempdir().unwrap();
        let page = format!("https://long.example/{}", "p".repeat(2_048 - 21));
        assert_eq!(page.len(), 2_048);
        let mut tree = emblem_domain::BookmarkTree::new();
        let url = |s: &str| emblem_primitives::SiteUrl::parse(s).unwrap();
        let by_add = tree
            .add(emblem_domain::BookmarkTree::ROOT, "  ", &url(&page))
            .unwrap()
            .id;
        let renamed = tree
            .add(
                emblem_domain::BookmarkTree::BAR,
                "named",
                &url(&format!("{page}?x")[..2_040]),
            )
            .unwrap()
            .id;
        tree.rename(renamed, "").unwrap();
        let folder = tree
            .new_folder(emblem_domain::BookmarkTree::ROOT, "Imported")
            .unwrap();
        tree.add_nodes(
            folder,
            &[emblem_domain::bookmarks::Node::Link {
                title: String::new(),
                url: url(&format!("https://grafted.example/{}", "g".repeat(2_000))),
            }],
        )
        .unwrap();
        tree.add(
            emblem_domain::BookmarkTree::ROOT,
            "Kept",
            &url("https://kept.example/"),
        )
        .unwrap();
        assert_eq!(tree.validate(), Ok(()));
        {
            let store = Store::open(dir.path()).unwrap();
            let mut b = Browser::new();
            let p = b
                .emit(Event::BookmarksChanged(Box::new(tree.clone())))
                .unwrap();
            store.write(|tx| tx.put(&p)).unwrap();
        }
        // The next launch: the same file, opened again.
        let store = Store::open(dir.path()).unwrap();
        let load = store.load_bookmarks_report(&FakeClock::new(1)).unwrap();
        assert_eq!(load.outcome, crate::BookmarksOutcome::Clean);
        assert_eq!(load.tree, tree);
        assert_eq!(load.tree.get(by_add).unwrap().title.chars().count(), 300);
        assert_eq!(load.tree.links().count(), 4);
        assert!(store.raw_keys(crate::tables::QUARANTINE).is_empty());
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
            no_pause: false,
            held: None,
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
