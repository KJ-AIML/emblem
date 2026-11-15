//! The downloads list is bounded in a run and on disk (whole-branch review F-2), end to end and
//! through the public API only: real `DownloadStarted` events go through `BrowserState::apply`
//! and `Persisted::from_event` into a `Writer` on a temporary profile. The rows of the downloads the
//! state dropped to stay within `DOWNLOAD_CAP` are deleted from the `downloads` table with the write
//! of the one that made room, and a restart loads what is left.

use std::collections::BTreeSet;
use std::error::Error;
use std::path::Path;
use std::time::Duration;

use emblem_domain::downloads::DOWNLOAD_CAP;
use emblem_domain::{BrowserState, DownloadEntry, DownloadState, Event, Tab};
use emblem_primitives::{DownloadId, Millis, SiteUrl, TabId};
use emblem_store::{Persisted, Store, Writer};
use emblem_testkit::FakeClock;

type Res<T> = Result<T, Box<dyn Error>>;

/// The ids that have a row in the `downloads` table, read with redb itself.
fn rows_in_table(dir: &Path) -> Res<BTreeSet<u64>> {
    use redb::{ReadableDatabase, ReadableTable, TableDefinition};
    let db = redb::Database::open(dir.join("emblem.redb"))?;
    let table = db
        .begin_read()?
        .open_table(TableDefinition::<&str, &[u8]>::new("downloads"))?;
    let mut found = BTreeSet::new();
    for row in table.iter()? {
        let (key, _) = row?;
        found.insert(key.value().parse()?);
    }
    Ok(found)
}

#[test]
fn downloads_dropped_for_room_are_deleted_from_the_table_and_a_restart_loads_the_cap() -> Res<()> {
    let dir = tempfile::tempdir()?;
    let mut state = BrowserState::default();
    let writer = Writer::spawn(Store::open(dir.path())?, Duration::from_millis(20));
    let mut emit = |event: Event| {
        state.apply(&event);
        if let Some(record) = Persisted::from_event(&event, &state) {
            writer.submit(record);
        }
    };
    let mut tab = Tab::new(TabId(1), Millis(0));
    tab.url = Some(SiteUrl::parse("https://example.com/")?);
    emit(Event::TabOpened(tab));
    // 1,500 downloads, each over before the next one starts.
    let total = 1_500_u64;
    for n in 1..=total {
        emit(Event::DownloadStarted {
            tab: TabId(1),
            id: DownloadId(n),
            entry: DownloadEntry {
                name: format!("f{n}.bin"),
                from: Some(SiteUrl::parse("https://a.example/f.bin")?),
                path: format!("/Downloads/f{n}.bin"),
                at: Millis(n),
                state: DownloadState::Running,
                done: 0,
                total: Some(1),
                private: false,
            },
        });
        emit(Event::DownloadChanged {
            id: DownloadId(n),
            state: DownloadState::Finished,
        });
    }
    drop(emit);
    assert_eq!(state.downloads.entries.len(), DOWNLOAD_CAP);
    writer.shutdown()?;

    // The table holds exactly the newest 1,000 rows: the 500 oldest were deleted, not only dropped
    // from memory.
    let cap = u64::try_from(DOWNLOAD_CAP)?;
    let want: BTreeSet<u64> = (total - cap + 1..=total).collect();
    assert_eq!(rows_in_table(dir.path())?, want);

    // A restart loads them.
    let store = Store::open(dir.path())?;
    let loaded = store.load_downloads(&FakeClock::new(0))?;
    assert_eq!(loaded.len(), DOWNLOAD_CAP);
    assert!(loaded.contains_key(&DownloadId(total)));
    assert!(!loaded.contains_key(&DownloadId(total - cap)));
    Ok(())
}
