//! The profile has a format number (whole-branch review C-3): the `meta` table's `profile_format`
//! row. A file without it is format 1 (every P2 and P3 file) and gets it written; a file stamped
//! above what this build reads is refused at open, with the file byte for byte as it was.
//!
//! The files here are built and read with `redb` directly, so the test does not take the store's
//! word for what the store wrote.

use std::error::Error;
use std::fs;
use std::path::Path;

use emblem_blueprint::Settings;
use emblem_domain::History;
use emblem_primitives::{Millis, SiteUrl};
use emblem_store::{PROFILE_FORMAT, Store, StoreError};
use emblem_testkit::FakeClock;
use redb::{
    Database, ReadableDatabase, ReadableTable, ReadableTableMetadata, TableDefinition, TableHandle,
};

type Res<T> = Result<T, Box<dyn Error>>;
type Table = TableDefinition<'static, &'static str, &'static [u8]>;

const SESSION: Table = TableDefinition::new("session");
const VISITS: Table = TableDefinition::new("visits");
const SETTINGS: Table = TableDefinition::new("settings");
const QUARANTINE: Table = TableDefinition::new("quarantine");
const META: Table = TableDefinition::new("meta");

fn file(dir: &Path) -> std::path::PathBuf {
    dir.join("emblem.redb")
}

/// The stamp as the file has it: `None` when there is no `meta` table or no row.
fn stamp(dir: &Path) -> Res<Option<String>> {
    let db = Database::open(file(dir))?;
    let txn = db.begin_read()?;
    let Ok(table) = txn.open_table(META) else {
        return Ok(None);
    };
    Ok(table
        .get("profile_format")?
        .map(|v| String::from_utf8_lossy(v.value()).into_owned()))
}

/// `None` when the file is byte for byte `before`, else where it first differs (the bytes
/// themselves are not printed: a profile file is megabytes).
fn difference(dir: &Path, before: &[u8]) -> Res<Option<String>> {
    let after = fs::read(file(dir))?;
    if after == before {
        return Ok(None);
    }
    let first = before.iter().zip(&after).position(|(a, b)| a != b);
    let differing = before.iter().zip(&after).filter(|(a, b)| a != b).count();
    Ok(Some(format!(
        "{} bytes before, {} after, {differing} differ, the first at {first:?}",
        before.len(),
        after.len()
    )))
}

/// The names of the tables the file has.
fn table_names(dir: &Path) -> Res<Vec<String>> {
    let db = Database::open(file(dir))?;
    let txn = db.begin_read()?;
    let mut names: Vec<String> = txn.list_tables()?.map(|t| t.name().to_owned()).collect();
    names.sort();
    Ok(names)
}

/// A profile as P2 wrote it: four tables (session, visits, settings, quarantine), P2's JSON, no
/// `meta`, and none of the tables P3 added.
fn write_p2_file(dir: &Path) -> Res<()> {
    let db = Database::create(file(dir))?;
    let txn = db.begin_write()?;
    {
        let mut session = txn.open_table(SESSION)?;
        let doc = br#"{"version":1,"selected":1,"tabs":[{"url":"https://a.test/","title":"A","pinned":true},{"url":"https://b.test/page","title":"B","pinned":false}]}"#;
        session.insert("current", doc.as_slice())?;
        let mut visits = txn.open_table(VISITS)?;
        let url = SiteUrl::parse("https://a.test/")?;
        let mut history = History::default();
        history.record(&url, "A", Millis(5_000));
        let entry = history.get(&url).ok_or("no entry")?;
        visits.insert(
            History::key(&url).as_str(),
            serde_json::to_vec(entry)?.as_slice(),
        )?;
        let mut settings = txn.open_table(SETTINGS)?;
        let custom = Settings {
            sleep_after_ms: 60_000,
            ..Settings::default()
        };
        settings.insert("current", serde_json::to_vec(&custom)?.as_slice())?;
        let mut quarantine = txn.open_table(QUARANTINE)?;
        quarantine.insert("session.unreadable-1", b"old bytes".as_slice())?;
    }
    txn.commit()?;
    Ok(())
}

/// A file with the stamp `value` in `meta` and a session row, as a later Emblem might leave it.
fn write_stamped_file(dir: &Path, value: &[u8]) -> Res<()> {
    let db = Database::create(file(dir))?;
    let txn = db.begin_write()?;
    {
        txn.open_table(META)?.insert("profile_format", value)?;
        let doc = br#"{"version":1,"selected":null,"tabs":[{"url":"https://later.test/","title":"later","pinned":false}]}"#;
        txn.open_table(SESSION)?.insert("current", doc.as_slice())?;
    }
    txn.commit()?;
    Ok(())
}

#[test]
fn a_fresh_store_gets_the_stamp() -> Res<()> {
    assert_eq!(PROFILE_FORMAT, 1);
    let dir = tempfile::tempdir()?;
    drop(Store::open(dir.path())?);
    assert_eq!(stamp(dir.path())?.as_deref(), Some("1"));
    // Opening it again keeps it, and does not stack a second row.
    drop(Store::open(dir.path())?);
    assert_eq!(stamp(dir.path())?.as_deref(), Some("1"));
    Ok(())
}

#[test]
fn a_p2_file_opens_loads_and_gets_the_stamp() -> Res<()> {
    let dir = tempfile::tempdir()?;
    write_p2_file(dir.path())?;
    assert_eq!(stamp(dir.path())?, None);
    assert_eq!(
        table_names(dir.path())?,
        ["quarantine", "session", "settings", "visits"]
    );

    let store = Store::open(dir.path())?;
    let clock = FakeClock::new(10_000);
    // Everything P2 wrote is read as before.
    let session = store.load_session(&clock)?.ok_or("no session")?;
    assert_eq!(session.tabs.len(), 2);
    assert_eq!(session.selected, Some(1));
    assert_eq!(store.load_settings(&clock)?.sleep_after_ms, 60_000);
    let history = store.load_history(&clock)?;
    assert_eq!(history.len(), 1);
    assert!(store.load_icons(&clock, &history)?.is_empty());
    assert_eq!(store.load_zoom()?.site_count(), 0);
    drop(store);

    // The stamp was written, the tables P3 added exist, and the old rows are still there.
    assert_eq!(stamp(dir.path())?.as_deref(), Some("1"));
    let names = table_names(dir.path())?;
    for expected in ["bookmarks", "curtain", "downloads", "icons", "meta", "zoom"] {
        assert!(
            names.iter().any(|n| n == expected),
            "{expected} missing from {names:?}"
        );
    }
    let db = Database::open(file(dir.path()))?;
    let txn = db.begin_read()?;
    assert_eq!(txn.open_table(QUARANTINE)?.len()?, 1);
    Ok(())
}

#[test]
fn a_file_stamped_above_this_build_is_refused_and_left_byte_for_byte() -> Res<()> {
    let dir = tempfile::tempdir()?;
    write_stamped_file(dir.path(), b"2")?;
    let before = fs::read(file(dir.path()))?;

    let refused = Store::open(dir.path())
        .err()
        .ok_or("a format 2 file was opened")?;
    assert_eq!(
        refused,
        StoreError::NewerFormat {
            found: 2,
            supported: 1
        }
    );
    // The words are for the person: what, which numbers, and that nothing was changed.
    let text = refused.to_string();
    for part in [
        "newer Emblem",
        "format 2",
        "format 1",
        "nothing in it was changed",
    ] {
        assert!(text.contains(part), "{text}");
    }
    assert_eq!(
        fs::read(file(dir.path()))?,
        before,
        "the refused file changed"
    );
    // It stays refused, and stays as it was, however often it is tried.
    for _ in 0..3 {
        assert!(matches!(
            Store::open(dir.path()),
            Err(StoreError::NewerFormat { found: 2, .. })
        ));
    }
    assert_eq!(difference(dir.path(), &before)?, None);
    // A much larger number is refused the same way, not wrapped or truncated.
    let big = tempfile::tempdir()?;
    write_stamped_file(big.path(), b"4294967296")?;
    let refused = Store::open(big.path()).err().ok_or("opened")?;
    assert!(
        matches!(
            refused,
            StoreError::NewerFormat {
                found: u32::MAX,
                ..
            }
        ),
        "{refused:?}"
    );
    Ok(())
}

#[test]
fn a_stamp_that_is_no_number_is_refused_and_the_file_is_left() -> Res<()> {
    for junk in [
        b"x".as_slice(),
        b"".as_slice(),
        b"-1".as_slice(),
        b"1.5".as_slice(),
    ] {
        let dir = tempfile::tempdir()?;
        write_stamped_file(dir.path(), junk)?;
        let before = fs::read(file(dir.path()))?;
        assert_eq!(
            Store::open(dir.path()).err(),
            Some(StoreError::Corrupt),
            "{junk:?}"
        );
        assert_eq!(difference(dir.path(), &before)?, None, "{junk:?}");
    }
    Ok(())
}

#[test]
fn a_stamp_of_this_build_is_kept() -> Res<()> {
    let dir = tempfile::tempdir()?;
    write_stamped_file(dir.path(), b"1")?;
    let store = Store::open(dir.path())?;
    let session = store
        .load_session(&FakeClock::new(0))?
        .ok_or("no session")?;
    assert_eq!(session.tabs.len(), 1);
    drop(store);
    assert_eq!(stamp(dir.path())?.as_deref(), Some("1"));
    Ok(())
}

/// The tables Emblem 0.1.7 knows (its `tables::ALL`).
const TABLES_OF_0_1_7: [&str; 12] = [
    "session",
    "visits",
    "settings",
    "icons",
    "downloads",
    "bookmarks",
    "curtain",
    "spaces",
    "profiles",
    "vault_never",
    "quarantine",
    "meta",
];

const ZOOM: Table = TableDefinition::new("zoom");

fn table(name: &'static str) -> Table {
    TableDefinition::new(name)
}

/// What 0.1.7 does to a file: it refuses a stamp above 1, opens each of its twelve tables, writes,
/// clears the history and compacts.
fn use_with_0_1_7(dir: &Path) -> Res<()> {
    let mut db = Database::create(file(dir))?;
    let txn = db.begin_write()?;
    {
        let meta = txn.open_table(META)?;
        let stamp = meta.get("profile_format")?.map(|v| v.value().to_vec());
        assert!(
            stamp.is_none() || stamp.as_deref() == Some(b"1"),
            "0.1.7 refuses this file: {stamp:?}"
        );
    }
    for name in TABLES_OF_0_1_7 {
        txn.open_table(table(name))?;
    }
    txn.open_table(META)?
        .insert("profile_format", b"1".as_slice())?;
    let doc = br#"{"version":1,"selected":null,"tabs":[{"url":"https://old.test/","title":"from 0.1.7","pinned":false}]}"#;
    txn.open_table(SESSION)?.insert("current", doc.as_slice())?;
    txn.open_table(VISITS)?.retain(|_, _| false)?;
    txn.commit()?;
    while db.compact()? {}
    Ok(())
}

/// #9: the zoom of each site is a table of its own under format 1. 0.1.7 opens a file this build
/// wrote, and what this build kept is still there afterwards; the other way, a file 0.1.7 made opens
/// here with what it held.
#[test]
fn the_zoom_table_keeps_no_older_emblem_out_and_outlives_its_use() -> Res<()> {
    use emblem_domain::{BrowserState, Event, Tab};
    use emblem_primitives::TabId;
    use emblem_store::Persisted;
    let clock = FakeClock::new(10_000);
    let dir = tempfile::tempdir()?;

    // Made by 0.1.7, opened here: nothing is lost, and there is no zoom yet.
    use_with_0_1_7(dir.path())?;
    assert!(!table_names(dir.path())?.iter().any(|n| n == "zoom"));
    let store = Store::open(dir.path())?;
    let session = store.load_session(&clock)?.ok_or("no session")?;
    assert_eq!(session.tabs[0].title, "from 0.1.7");
    assert_eq!(store.load_zoom()?.site_count(), 0);

    // A site is zoomed here.
    let mut state = BrowserState::default();
    state.apply(&Event::TabOpened(Tab::new(TabId(1), Millis(0))));
    let event = Event::SiteZoomed {
        tab: TabId(1),
        host: "a.test".to_owned(),
        permille: 1210,
        at: Millis(5),
    };
    state.apply(&event);
    let record = Persisted::from_event(&event, &state).ok_or("no record")?;
    store.write(|tx| tx.put(&record))?;
    drop(store);
    assert_eq!(stamp(dir.path())?.as_deref(), Some("1"));

    // Back to 0.1.7: it opens the file, uses it, clears its history and compacts it...
    use_with_0_1_7(dir.path())?;
    let db = Database::open(file(dir.path()))?;
    assert_eq!(db.begin_read()?.open_table(ZOOM)?.len()?, 1);
    drop(db);
    // ... and here the site is still at its size, next to what 0.1.7 wrote.
    let store = Store::open(dir.path())?;
    assert_eq!(store.load_zoom()?, state.zoom);
    assert!(store.load_session(&clock)?.is_some());
    Ok(())
}
