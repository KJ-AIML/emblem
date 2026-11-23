//! The vault's Never sites in the world file (P4): the `vault_never` table, its record and its
//! tolerant loader. The old file is built with `redb` directly, as P5 left it (no `vault_never`).

use std::collections::BTreeSet;
use std::error::Error;
use std::path::Path;

use emblem_domain::{BrowserState, Event};
use emblem_store::{Persisted, Record, Store, VaultNeverDoc};
use emblem_testkit::FakeClock;
use redb::{Database, ReadableDatabase, ReadableTableMetadata, TableDefinition};

type Res<T> = Result<T, Box<dyn Error>>;
type Table = TableDefinition<'static, &'static str, &'static [u8]>;

const P5_TABLES: [&str; 11] = [
    "session",
    "visits",
    "settings",
    "icons",
    "downloads",
    "bookmarks",
    "curtain",
    "spaces",
    "profiles",
    "quarantine",
    "meta",
];
const META: Table = TableDefinition::new("meta");
const VAULT_NEVER: Table = TableDefinition::new("vault_never");

fn file(dir: &Path) -> std::path::PathBuf {
    dir.join("emblem.redb")
}

fn record(event: &Event, st: &mut BrowserState) -> Res<Persisted<Record>> {
    st.apply(event);
    Persisted::from_event(event, st).ok_or_else(|| format!("no record for {event:?}").into())
}

#[test]
fn the_never_list_is_written_whole_and_loads_back_after_a_reopen() -> Res<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let clock = FakeClock::new(1);
    let mut st = BrowserState::default();
    for event in [
        Event::VaultNeverAdded {
            site: "https://a.test".to_owned(),
        },
        Event::VaultNeverAdded {
            site: "http://127.0.0.1:8123".to_owned(),
        },
        Event::VaultNeverRemoved {
            site: "https://a.test".to_owned(),
        },
    ] {
        let p = record(&event, &mut st)?;
        let Record::VaultNever(doc) = p.get() else {
            return Err(format!("{event:?} gave {:?}", p.get()).into());
        };
        assert_eq!(
            doc.sites,
            st.vault.never.iter().cloned().collect::<Vec<_>>()
        );
        store.write(|tx| tx.put(&p))?;
    }
    let want = BTreeSet::from(["http://127.0.0.1:8123".to_owned()]);
    assert_eq!(store.load_vault_never(&clock)?, want);
    drop(store);
    let store = Store::open(dir.path())?;
    assert_eq!(store.load_vault_never(&clock)?, want);
    // The row is plain JSON.
    drop(store);
    let db = Database::open(file(dir.path()))?;
    let txn = db.begin_read()?;
    let table = txn.open_table(VAULT_NEVER)?;
    let row = table.get("current")?.ok_or("no row")?;
    let doc: VaultNeverDoc = serde_json::from_slice(row.value())?;
    assert_eq!(doc.sites, ["http://127.0.0.1:8123"]);
    Ok(())
}

#[test]
fn an_old_world_file_without_the_table_loads_with_none_and_keeps_its_format() -> Res<()> {
    let dir = tempfile::tempdir()?;
    {
        let db = Database::create(file(dir.path()))?;
        let txn = db.begin_write()?;
        for name in P5_TABLES {
            txn.open_table(TableDefinition::<&str, &[u8]>::new(name))?;
        }
        txn.open_table(META)?
            .insert("profile_format", b"1".as_slice())?;
        txn.commit()?;
    }
    let store = Store::open(dir.path())?;
    assert!(store.load_vault_never(&FakeClock::new(1))?.is_empty());
    drop(store);
    let db = Database::open(file(dir.path()))?;
    let txn = db.begin_read()?;
    // Opening made the table, empty.
    assert_eq!(txn.open_table(VAULT_NEVER)?.len()?, 0);
    let meta = txn.open_table(META)?;
    let stamp = meta.get("profile_format")?.ok_or("no stamp")?;
    assert_eq!(stamp.value(), b"1");
    Ok(())
}

#[test]
fn an_unreadable_row_is_set_aside_and_loads_as_none() -> Res<()> {
    let dir = tempfile::tempdir()?;
    drop(Store::open(dir.path())?);
    {
        let db = Database::open(file(dir.path()))?;
        let txn = db.begin_write()?;
        txn.open_table(VAULT_NEVER)?
            .insert("current", b"[not json".as_slice())?;
        txn.commit()?;
    }
    let store = Store::open(dir.path())?;
    assert!(store.load_vault_never(&FakeClock::new(1))?.is_empty());
    Ok(())
}

#[test]
fn the_runtime_vault_events_give_no_record() {
    let st = BrowserState::default();
    for event in [
        Event::VaultIndexLoaded { entries: vec![] },
        Event::VaultOfferClosed {
            tab: emblem_primitives::TabId(1),
        },
        Event::VaultPromptClosed {
            tab: emblem_primitives::TabId(1),
        },
        Event::VaultSignIn {
            tracker: Default::default(),
        },
        Event::VaultOff,
    ] {
        assert!(Persisted::from_event(&event, &st).is_none(), "{event:?}");
    }
}
