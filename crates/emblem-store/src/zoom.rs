//! The zoom of each site (`zoom` table, one row per host, #9): reading it back at launch, and
//! clearing it.
//!
//! **The table is additive, so the profile format stays 1.** An Emblem that does not name the table
//! (0.1.7 and before) opens the file as before, reads and writes its own tables and never touches
//! this one (`tables::META` says why); the levels are there again when a newer one opens the file. A
//! file from such an Emblem has no table: `Store::open` makes it, empty. (A higher stamp would make
//! 0.1.7 refuse the whole profile, for a list of percentages.)
//!
//! A row that is of no use (`emblem_domain::zoom::read_row`) is deleted, as an unreadable icon or
//! download row is: it held one percentage, and nothing can be done with it. So are the rows past
//! `zoom::MAX_SITES`, the sites zoomed longest ago first. A row over `zoom::MAX_ROW_BYTES` is not
//! parsed.

use emblem_domain::Zoom;
use emblem_domain::zoom::{SiteLevel, read_row};
use redb::{ReadableDatabase, ReadableTable};

use crate::{ProfileTx, Store, StoreError, redb_err, tables};

impl Store {
    /// The zoom of every site, and the `zoom` table made to match it (see the module docs).
    pub fn load_zoom(&self) -> Result<Zoom, StoreError> {
        let mut rows: Vec<(String, SiteLevel)> = Vec::new();
        let mut remove: Vec<String> = Vec::new();
        {
            let txn = self.db.begin_read().map_err(redb_err)?;
            let table = txn.open_table(tables::ZOOM).map_err(redb_err)?;
            for row in table.iter().map_err(redb_err)? {
                let (key, value) = row.map_err(redb_err)?;
                let host = key.value().to_owned();
                match read_row(&host, value.value()) {
                    Some(level) => rows.push((host, level)),
                    None => remove.push(host),
                }
            }
        }
        let (zoom, dropped) = Zoom::from_rows(rows);
        remove.extend(dropped);
        if !remove.is_empty() {
            self.write(|tx| {
                let mut table = tx.txn.open_table(tables::ZOOM).map_err(redb_err)?;
                for host in &remove {
                    table.remove(host.as_str()).map_err(redb_err)?;
                }
                Ok(())
            })?;
        }
        Ok(zoom)
    }

    /// Forgets the zoom of every site (`Record::SiteZoomsCleared`) and compacts the file, so the
    /// names of the sites are not left in it (ADR-003: after every clear). The writer calls this on
    /// its own thread.
    pub fn clear_zoom(&mut self) -> Result<(), StoreError> {
        self.write(ProfileTx::clear_zoom)?;
        self.compact()
    }
}

impl ProfileTx {
    /// Deletes every row of `zoom`.
    pub(crate) fn clear_zoom(&mut self) -> Result<(), StoreError> {
        let mut table = self.txn.open_table(tables::ZOOM).map_err(redb_err)?;
        table.retain(|_, _| false).map_err(redb_err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::persisted::fixtures::*;
    use crate::tables::{QUARANTINE, ZOOM};
    use emblem_domain::zoom::{DEFAULT, MAX_ROW_BYTES, MAX_SITES, encode_row};
    use emblem_domain::{Event, Tab, TabOrigin};
    use emblem_primitives::{Millis, TabId};

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        (dir, store)
    }

    fn zoomed(tab: u64, host: &str, permille: u16, at: u64) -> Event {
        Event::SiteZoomed {
            tab: TabId(tab),
            host: host.to_owned(),
            permille,
            at: Millis(at),
        }
    }

    #[test]
    fn a_level_is_written_replaced_and_gone_at_a_hundred_percent() {
        let (dir, store) = store();
        let mut b = Browser::new();
        b.open(1, "https://a.test/", "A", false).unwrap();
        for event in [
            zoomed(1, "a.test", 1100, 1),
            zoomed(1, "a.test", 1210, 2),
            zoomed(1, "b.test", 909, 3),
        ] {
            let record = b.emit(event).unwrap();
            store.write(|tx| tx.put(&record)).unwrap();
        }
        drop(store);
        let store = Store::open(dir.path()).unwrap();
        let zoom = store.load_zoom().unwrap();
        // What the store gives back is what the state held.
        assert_eq!(zoom, b.state.zoom);
        assert_eq!(
            (zoom.of_site("a.test"), zoom.of_site("b.test")),
            (1210, 909)
        );
        // Actual size again: no row. Taken off the list: no row.
        let back = b.emit(zoomed(1, "a.test", DEFAULT, 4)).unwrap();
        store.write(|tx| tx.put(&back)).unwrap();
        assert_eq!(store.raw_keys(ZOOM), ["b.test"]);
        let forgotten = b
            .emit(Event::SiteZoomForgotten {
                host: "b.test".to_owned(),
            })
            .unwrap();
        store.write(|tx| tx.put(&forgotten)).unwrap();
        assert!(store.raw_keys(ZOOM).is_empty());
        assert_eq!(store.load_zoom().unwrap(), Zoom::default());
    }

    /// R4: the record of a private tab's zoom cannot be made, whoever sends the event, and a normal
    /// tab does not read its level from the state either.
    #[test]
    fn a_private_tabs_zoom_has_no_record_and_no_normal_tab_can_read_it() {
        let mut b = Browser::new();
        b.open(1, "https://a.test/", "A", false).unwrap();
        assert_eq!(b.open(2, "https://secret.test/", "S", true), None);
        let mut bench = Tab::new(TabId(3), Millis(0));
        bench.origin = TabOrigin::Bench;
        assert_eq!(b.emit(Event::TabOpened(bench)), None);
        for tab in [2, 3, 99] {
            let event = zoomed(tab, "secret.test", 1500, 1);
            assert_eq!(b.emit(event.clone()), None, "{tab}");
            assert_eq!(
                crate::Persisted::from_event(&event, &emblem_domain::BrowserState::default()),
                None
            );
            assert_eq!(b.state.zoom.of_site("secret.test"), DEFAULT, "{tab}");
        }
        // Nor does a private tab change, or take away, what the person's own tab set.
        b.emit(zoomed(1, "a.test", 1100, 2)).unwrap();
        for permille in [1500, DEFAULT] {
            assert_eq!(b.emit(zoomed(2, "a.test", permille, 3)), None);
            assert_eq!(b.state.zoom.of_site("a.test"), 1100);
        }
        // Its own level is the tab's, which no record holds.
        assert_eq!(
            b.emit(Event::TabZoomed {
                id: TabId(2),
                permille: 1500
            }),
            None
        );
    }

    #[test]
    fn a_useless_row_is_deleted_and_the_others_load() {
        let (_dir, store) = store();
        let good = encode_row(SiteLevel {
            permille: 1331,
            at: Millis(5),
        })
        .unwrap();
        let mut long = good.clone();
        long.resize(MAX_ROW_BYTES + 1, b' ');
        store.raw_put(ZOOM, "a.test", &good);
        store.raw_put(ZOOM, "b.test", b"{ not json");
        store.raw_put(ZOOM, "c.test", br#"{"permille":1000,"at":1}"#);
        store.raw_put(ZOOM, "d.test", &long);
        store.raw_put(ZOOM, "Not A Host", &good);
        let zoom = store.load_zoom().unwrap();
        assert_eq!((zoom.site_count(), zoom.of_site("a.test")), (1, 1331));
        assert_eq!(store.raw_keys(ZOOM), ["a.test"]);
        assert_eq!(store.raw_get(ZOOM, "a.test"), Some(good));
        assert!(store.raw_keys(QUARANTINE).is_empty());
    }

    #[test]
    fn rows_past_the_cap_go_the_ones_zoomed_longest_ago_first() {
        let (_dir, store) = store();
        for n in 0..MAX_SITES + 2 {
            let level = SiteLevel {
                permille: 1100,
                at: Millis(u64::try_from(n).unwrap()),
            };
            store.raw_put(ZOOM, &format!("s{n:04}.test"), &encode_row(level).unwrap());
        }
        let zoom = store.load_zoom().unwrap();
        assert_eq!(zoom.site_count(), MAX_SITES);
        let keys = store.raw_keys(ZOOM);
        assert_eq!(keys.len(), MAX_SITES);
        assert_eq!(keys.first().map(String::as_str), Some("s0002.test"));
    }
}
