//! Spaces and profiles in the file (P5): the two tables (`spaces` in a profile's file, `profiles` in
//! the world's), the records that write them and the loaders that read them back.
//!
//! The old file here is built with `redb` directly, so the test does not take the store's word for
//! what an older Emblem left: a profile with the tables of P3 and none of the P5 ones.

use std::error::Error;
use std::path::Path;
use std::time::Duration;

use emblem_blueprint::{NewTabShortcut, NewTabSites};
use emblem_domain::{
    BrowserState, Event, Persistence, Profile, Profiles, SessionDoc, Space, Spaces,
};
use emblem_primitives::{ProfileId, SpaceId};
use emblem_store::{Persisted, Record, Store, Writer};
use emblem_testkit::FakeClock;
use redb::{
    Database, ReadableDatabase, ReadableTable, ReadableTableMetadata, TableDefinition, TableHandle,
};

type Res<T> = Result<T, Box<dyn Error>>;
type Table = TableDefinition<'static, &'static str, &'static [u8]>;

const OLD_TABLES: [&str; 9] = [
    "session",
    "visits",
    "settings",
    "icons",
    "downloads",
    "bookmarks",
    "curtain",
    "quarantine",
    "meta",
];
const SESSION: Table = TableDefinition::new("session");
const SPACES: Table = TableDefinition::new("spaces");
const PROFILES: Table = TableDefinition::new("profiles");
const QUARANTINE: Table = TableDefinition::new("quarantine");
const META: Table = TableDefinition::new("meta");

fn file(dir: &Path) -> std::path::PathBuf {
    dir.join("emblem.redb")
}

fn space(id: u64, name: &str, icon: &str) -> Space {
    Space {
        id: SpaceId::from_raw(id),
        name: name.to_owned(),
        icon: icon.to_owned(),
        shares_sign_ins: id % 2 == 1,
        agent: false,
        // A different accent for each, so a round trip that drops it shows.
        accent: u8::try_from(id % 8).unwrap_or(0),
        new_tab: None,
    }
}

fn profile(id: &str, name: &str) -> Profile {
    Profile {
        id: ProfileId::parse(id).unwrap_or_else(|_| ProfileId::personal()),
        name: name.to_owned(),
    }
}

/// A state with three spaces (the second current) and two profiles (the second current).
fn state() -> BrowserState {
    BrowserState {
        spaces: Spaces::from_parts(
            vec![
                space(1, "Personal", "🏠"),
                space(2, "Work", "💼"),
                space(5, "Fun", "🎮"),
            ],
            SpaceId::from_raw(2),
        ),
        profiles: Profiles::from_parts(
            vec![profile("personal", "Personal"), profile("p2", "School")],
            ProfileId::parse("p2").unwrap_or_else(|_| ProfileId::personal()),
        ),
        ..BrowserState::default()
    }
}

/// The record `event` leaves, asked as the engine asks: after the event is applied.
fn record(event: &Event, st: &mut BrowserState) -> Res<Persisted<Record>> {
    st.apply(event);
    Persisted::from_event(event, st).ok_or_else(|| format!("no record for {event:?}").into())
}

fn table_names(dir: &Path) -> Res<Vec<String>> {
    let db = Database::open(file(dir))?;
    let txn = db.begin_read()?;
    let mut names: Vec<String> = txn.list_tables()?.map(|t| t.name().to_owned()).collect();
    names.sort();
    Ok(names)
}

/// A profile as P3 left it: the nine tables it had, a stamp, and a session of two tabs.
fn write_p3_file(dir: &Path) -> Res<()> {
    std::fs::create_dir_all(dir)?;
    let db = Database::create(file(dir))?;
    let txn = db.begin_write()?;
    for name in OLD_TABLES {
        txn.open_table(TableDefinition::<&str, &[u8]>::new(name))?;
    }
    txn.open_table(META)?
        .insert("profile_format", b"1".as_slice())?;
    let mut strip = emblem_domain::Strip::default();
    for (n, title) in [(1, "One"), (2, "Two")] {
        let mut tab =
            emblem_domain::Tab::new(emblem_primitives::TabId(n), emblem_primitives::Millis(0));
        tab.title = title.to_owned();
        tab.url = Some(emblem_primitives::SiteUrl::parse(&format!(
            "https://t{n}.test/"
        ))?);
        strip.insert_after_selected(tab);
    }
    strip.selected = Some(emblem_primitives::TabId(2));
    let doc = serde_json::to_vec(&SessionDoc::capture(&strip))?;
    txn.open_table(SESSION)?.insert("current", doc.as_slice())?;
    txn.commit()?;
    Ok(())
}

#[test]
fn the_two_tables_exist_in_a_new_file_and_the_format_is_still_1() -> Res<()> {
    let dir = tempfile::tempdir()?;
    drop(Store::open(dir.path())?);
    let names = table_names(dir.path())?;
    assert!(names.iter().any(|n| n == "spaces"), "{names:?}");
    assert!(names.iter().any(|n| n == "profiles"), "{names:?}");
    // P4 added `vault_never`, #9 `zoom`.
    assert_eq!(names.len(), 13, "{names:?}");
    let db = Database::open(file(dir.path()))?;
    let txn = db.begin_read()?;
    let stamp = txn
        .open_table(META)?
        .get("profile_format")?
        .map(|row| row.value().to_vec());
    assert_eq!(stamp.as_deref(), Some(b"1".as_slice()));
    assert_eq!(emblem_store::PROFILE_FORMAT, 1);
    Ok(())
}

#[test]
fn an_old_profile_with_no_spaces_or_profiles_table_opens_with_the_defaults_and_its_session()
-> Res<()> {
    let dir = tempfile::tempdir()?;
    write_p3_file(dir.path())?;
    let names = table_names(dir.path())?;
    assert!(
        !names.iter().any(|n| n == "spaces" || n == "profiles"),
        "{names:?}"
    );

    let store = Store::open(dir.path())?;
    let clock = FakeClock::new(10_000);
    // One Personal space and one Personal profile, and nothing was set aside for the missing rows.
    assert_eq!(store.load_spaces(&clock)?, Spaces::default());
    assert_eq!(store.load_profiles(&clock)?, Profiles::default());
    // The session of the old file is intact: its two tabs and the selection.
    let session = store.load_session(&clock)?.ok_or("no session")?;
    assert_eq!(session.tabs.len(), 2);
    assert_eq!(session.selected, Some(1));
    drop(store);
    // Opening created the tables (empty) and wrote no row of either.
    let db = Database::open(file(dir.path()))?;
    let txn = db.begin_read()?;
    assert_eq!(txn.open_table(SPACES)?.len()?, 0);
    assert_eq!(txn.open_table(PROFILES)?.len()?, 0);
    assert_eq!(txn.open_table(QUARANTINE)?.len()?, 0);
    Ok(())
}

/// The thirteen events of spaces and profiles.
fn the_thirteen_events() -> Vec<Event> {
    let two = SpaceId::from_raw(2);
    let p2 = ProfileId::parse("p2").unwrap_or_else(|_| ProfileId::personal());
    vec![
        Event::SpaceAdded {
            space: space(9, "New", "🚀"),
        },
        Event::SpaceRenamed {
            space: two,
            name: "Job".to_owned(),
        },
        Event::SpaceIconSet {
            space: two,
            icon: "🎮".to_owned(),
        },
        Event::SpaceAccentSet {
            space: two,
            accent: 6,
        },
        Event::SpaceNewTabSet {
            space: two,
            sites: NewTabSites::default(),
        },
        Event::SpaceMoved { space: two, to: 0 },
        Event::SpaceRemoved { space: two },
        Event::SpaceEntered { space: two },
        Event::TabMovedToSpace {
            tab: emblem_primitives::TabId(1),
            space: two,
        },
        Event::ProfileAdded {
            profile: profile("p3", "New"),
        },
        Event::ProfileRenamed {
            profile: p2.clone(),
            name: "Uni".to_owned(),
        },
        Event::ProfileRemoved {
            profile: p2.clone(),
        },
        Event::ProfileSwitched { profile: p2 },
    ]
}

#[test]
fn each_of_the_thirteen_events_leaves_the_whole_list_of_its_kind_as_the_state_holds_it() -> Res<()>
{
    let events = the_thirteen_events();
    assert_eq!(events.len(), 13);
    for event in events {
        // The event is applied first (S1 gave the space events their `apply`), so the lists are
        // the ones it left. The tab that moves is a user tab of the first space.
        let mut st = state();
        let mut tab =
            emblem_domain::Tab::new(emblem_primitives::TabId(1), emblem_primitives::Millis(0));
        tab.url = Some(emblem_primitives::SiteUrl::parse("https://t1.test/")?);
        st.apply(&Event::SpaceEntered {
            space: SpaceId::FIRST,
        });
        st.apply(&Event::TabOpened(tab));
        let p = record(&event, &mut st)?;
        let is_space_event = matches!(
            event,
            Event::SpaceAdded { .. }
                | Event::SpaceRenamed { .. }
                | Event::SpaceIconSet { .. }
                | Event::SpaceAccentSet { .. }
                | Event::SpaceNewTabSet { .. }
                | Event::SpaceMoved { .. }
                | Event::SpaceRemoved { .. }
                | Event::SpaceEntered { .. }
        );
        match p.get() {
            Record::Spaces(doc) if is_space_event => {
                assert_eq!(doc.list, st.spaces.list(), "{event:?}");
                assert_eq!(doc.current, st.spaces.current(), "{event:?}");
            }
            // The tab that moved is in the session of the whole state, not in the list.
            Record::Session(doc) if matches!(event, Event::TabMovedToSpace { .. }) => {
                assert_eq!(doc.spaces.len(), 1, "{event:?}");
                assert_eq!(doc.spaces[0].tabs.len(), 1, "{event:?}");
            }
            Record::Profiles(doc) if !is_space_event => {
                assert_eq!(doc.list, st.profiles.list(), "{event:?}");
                assert_eq!(&doc.current, st.profiles.current(), "{event:?}");
            }
            other => return Err(format!("{event:?} gave {other:?}").into()),
        }
    }
    Ok(())
}

#[test]
fn the_records_are_written_to_their_tables_and_load_back_after_a_reopen() -> Res<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let clock = FakeClock::new(1);
    let mut st = state();
    for event in [
        Event::SpaceEntered {
            space: SpaceId::from_raw(5),
        },
        Event::ProfileSwitched {
            profile: ProfileId::personal(),
        },
    ] {
        let p = record(&event, &mut st)?;
        store.write(|tx| tx.put(&p))?;
    }
    // The state's own lists, not the defaults: three spaces, two profiles, in order, current kept.
    assert_eq!(store.load_spaces(&clock)?, st.spaces);
    assert_eq!(store.load_profiles(&clock)?, st.profiles);
    let spaces = store.load_spaces(&clock)?;
    let names: Vec<_> = spaces.list().iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["Personal", "Work", "Fun"]);
    // The event was applied, so the space entered is the one that was written as current.
    assert_eq!(spaces.current(), SpaceId::from_raw(5));
    assert!(!spaces.list()[1].shares_sign_ins);
    drop(store);

    // After a reopen too.
    let store = Store::open(dir.path())?;
    assert_eq!(store.load_spaces(&clock)?, st.spaces);
    assert_eq!(store.load_profiles(&clock)?.list().len(), 2);
    assert_eq!(
        store.load_profiles(&clock)?.current(),
        st.profiles.current()
    );
    Ok(())
}

#[test]
fn the_row_is_plain_json_a_dump_can_read() -> Res<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let mut st = BrowserState::default();
    let p = record(
        &Event::SpaceEntered {
            space: SpaceId::FIRST,
        },
        &mut st,
    )?;
    store.write(|tx| tx.put(&p))?;
    let p = record(
        &Event::ProfileSwitched {
            profile: ProfileId::personal(),
        },
        &mut st,
    )?;
    store.write(|tx| tx.put(&p))?;
    drop(store);
    let db = Database::open(file(dir.path()))?;
    let txn = db.begin_read()?;
    let spaces = txn
        .open_table(SPACES)?
        .get("current")?
        .map(|r| r.value().to_vec());
    assert_eq!(
        spaces.as_deref().map(String::from_utf8_lossy).as_deref(),
        Some(
            r#"{"list":[{"id":1,"name":"Personal","icon":"🏠","shares_sign_ins":true,"accent":0}],"current":1,"next":2}"#
        )
    );
    let profiles = txn
        .open_table(PROFILES)?
        .get("current")?
        .map(|r| r.value().to_vec());
    assert_eq!(
        profiles.as_deref().map(String::from_utf8_lossy).as_deref(),
        Some(r#"{"list":[{"id":"personal","name":"Personal"}],"current":"personal","next":2}"#)
    );
    Ok(())
}

#[test]
fn a_row_that_cannot_be_read_is_set_aside_and_the_default_comes_back() -> Res<()> {
    let dir = tempfile::tempdir()?;
    drop(Store::open(dir.path())?);
    {
        let db = Database::open(file(dir.path()))?;
        let txn = db.begin_write()?;
        txn.open_table(SPACES)?
            .insert("current", b"not json".as_slice())?;
        // A profile id that is no id: the whole document is unreadable, not half of it.
        txn.open_table(PROFILES)?.insert(
            "current",
            br#"{"list":[{"id":"../x","name":"W"}],"current":"personal"}"#.as_slice(),
        )?;
        txn.commit()?;
    }
    let store = Store::open(dir.path())?;
    let clock = FakeClock::new(777);
    assert_eq!(store.load_spaces(&clock)?, Spaces::default());
    assert_eq!(store.load_profiles(&clock)?, Profiles::default());
    drop(store);
    let db = Database::open(file(dir.path()))?;
    let txn = db.begin_read()?;
    let quarantine = txn.open_table(QUARANTINE)?;
    let keys: Vec<String> = quarantine
        .iter()?
        .map(|row| row.map(|(k, _)| k.value().to_owned()))
        .collect::<Result<_, _>>()?;
    assert_eq!(keys, ["profiles.unreadable-777", "spaces.unreadable-777"]);
    // The rows left their tables, so the next load finds none and nothing is read twice.
    assert_eq!(txn.open_table(SPACES)?.len()?, 0);
    assert_eq!(txn.open_table(PROFILES)?.len()?, 0);
    Ok(())
}

#[test]
fn a_stored_accent_that_is_wrong_is_mended_and_never_drops_the_list() -> Res<()> {
    // P6 review L5: `accent` was a strict `u8`, so one `300` or `-1` (a hand edit, a build that
    // widened the range) failed the whole document, which was set aside and the person was left with
    // the default space. Any integer is read and clamped to 0..=7; anything else is 0; the other
    // spaces and the current one are kept.
    let dir = tempfile::tempdir()?;
    drop(Store::open(dir.path())?);
    {
        let db = Database::open(file(dir.path()))?;
        let txn = db.begin_write()?;
        let row = |id: u64, accent: &str| {
            format!(r#"{{"id":{id},"name":"S{id}","icon":"🏠","shares_sign_ins":true{accent}}}"#)
        };
        let list = [
            row(1, r#","accent":300"#),
            row(2, r#","accent":-1"#),
            row(3, r#","accent":3.0"#),
            row(4, r#","accent":"x""#),
            row(5, r#","accent":null"#),
            row(6, ""),
            row(7, r#","accent":5"#),
            row(8, r#","accent":{"a":1}"#),
            row(9, r#","accent":[4]"#),
            row(10, r#","accent":true"#),
            row(11, r#","accent":99999999999999999999999"#),
            row(12, r#","accent":-99999999999999999999999"#),
        ]
        .join(",");
        txn.open_table(SPACES)?.insert(
            "current",
            format!(r#"{{"list":[{list}],"current":7,"next":13}}"#).as_bytes(),
        )?;
        txn.commit()?;
    }
    let store = Store::open(dir.path())?;
    let clock = FakeClock::new(5);
    let spaces = store
        .load_spaces_stored(&clock)?
        .ok_or("the list was set aside")?;
    let accents: Vec<(u64, u8)> = spaces
        .list()
        .iter()
        .map(|s| (s.id.get(), s.accent))
        .collect();
    assert_eq!(
        accents,
        [
            (1, 7),  // 300 is above the last colour
            (2, 0),  // -1 is below the first
            (3, 0),  // a float is no integer
            (4, 0),  // a string
            (5, 0),  // null
            (6, 0),  // missing
            (7, 5),  // a good one is kept
            (8, 0),  // an object
            (9, 0),  // an array
            (10, 0), // a boolean
            (11, 0), // too big for any integer type: JSON reads it as a float
            (12, 0), // and the same below
        ]
    );
    assert_eq!(spaces.current(), SpaceId::from_raw(7), "the rest was read");
    drop(store);
    // Nothing was set aside.
    let db = Database::open(file(dir.path()))?;
    let txn = db.begin_read()?;
    assert_eq!(txn.open_table(QUARANTINE)?.len()?, 0);
    assert_eq!(txn.open_table(SPACES)?.len()?, 1);
    Ok(())
}

#[test]
fn a_stored_list_that_is_wrong_is_mended_on_load() -> Res<()> {
    let dir = tempfile::tempdir()?;
    drop(Store::open(dir.path())?);
    {
        let db = Database::open(file(dir.path()))?;
        let txn = db.begin_write()?;
        // No first space, a name of white space, an id twice, a current space that is not there,
        // and fields a later build may add.
        txn.open_table(SPACES)?.insert(
            "current",
            r#"{"list":[{"id":3,"name":"  ","icon":"x"},{"id":3,"name":"Again","icon":"🎮"}],"current":9,"later":true}"#
                .as_bytes(),
        )?;
        // Personal missing, current missing.
        txn.open_table(PROFILES)?.insert(
            "current",
            br#"{"list":[{"id":"p2","name":"Work"}]}"#.as_slice(),
        )?;
        txn.commit()?;
    }
    let store = Store::open(dir.path())?;
    let clock = FakeClock::new(5);
    let spaces = store.load_spaces(&clock)?;
    let shape: Vec<_> = spaces
        .list()
        .iter()
        .map(|s| (s.id.get(), s.name.as_str()))
        .collect();
    assert_eq!(shape, [(1, "Personal"), (3, "Space")]);
    assert_eq!(spaces.current(), SpaceId::FIRST);
    assert!(emblem_domain::spaces::valid_icon(&spaces.list()[1].icon));
    let profiles = store.load_profiles(&clock)?;
    let ids: Vec<_> = profiles.list().iter().map(|p| p.id.as_str()).collect();
    assert_eq!(ids, ["personal", "p2"]);
    assert!(profiles.current().is_personal());
    Ok(())
}

#[test]
fn the_writer_keeps_only_the_latest_list_of_each_and_writes_it_on_shutdown() -> Res<()> {
    let dir = tempfile::tempdir()?;
    let writer = Writer::spawn(Store::open(dir.path())?, Duration::from_secs(60));
    let stats = writer.stats();
    let mut st = state();
    // Three spaces records and two profiles records in a burst; only the last of each is written.
    for space in [1, 2, 5] {
        st.spaces = Spaces::from_parts(st.spaces.list().to_vec(), SpaceId::from_raw(space));
        writer.submit(record(
            &Event::SpaceEntered {
                space: SpaceId::from_raw(space),
            },
            &mut st,
        )?);
    }
    for profile in ["p2", "personal"] {
        let profile = ProfileId::parse(profile)?;
        st.profiles = Profiles::from_parts(st.profiles.list().to_vec(), profile.clone());
        writer.submit(record(&Event::ProfileSwitched { profile }, &mut st)?);
    }
    writer.shutdown()?;
    assert_eq!((stats.writes(), stats.records()), (1, 2));
    let store = Store::open(dir.path())?;
    let clock = FakeClock::new(0);
    assert_eq!(store.load_spaces(&clock)?.current(), SpaceId::from_raw(5));
    assert!(store.load_profiles(&clock)?.current().is_personal());
    Ok(())
}

#[test]
fn a_tab_that_moves_is_written_from_the_tab_and_never_when_it_is_private() {
    // R4: the tab's own persistence decides, in whichever space it is. A tab the state does not
    // know is not written (a lost write, never a leak), and a private tab never moves.
    let mut st = state();
    let unknown = Event::TabMovedToSpace {
        tab: emblem_primitives::TabId(404),
        space: SpaceId::FIRST,
    };
    assert_eq!(unknown.persistence(&st), Persistence::Never);
    assert!(record(&unknown, &mut st).is_err());

    let mut private =
        emblem_domain::Tab::new(emblem_primitives::TabId(7), emblem_primitives::Millis(0));
    private.private = true;
    st.apply(&Event::SpaceEntered {
        space: SpaceId::FIRST,
    });
    st.apply(&Event::TabOpened(private));
    let moved = Event::TabMovedToSpace {
        tab: emblem_primitives::TabId(7),
        space: SpaceId::from_raw(2),
    };
    assert_eq!(moved.persistence(&st), Persistence::Never);
    assert!(record(&moved, &mut st).is_err());
    assert!(
        st.strip.get(emblem_primitives::TabId(7)).is_some(),
        "it stayed"
    );
}

// ---- the mark of ids that were used (P5 W3) ---------------------------------------------------------

#[test]
fn the_ids_of_deleted_spaces_and_profiles_are_remembered_in_the_row_and_survive_a_reopen() -> Res<()>
{
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let clock = FakeClock::new(1);
    let mut st = state();
    // The highest space (5) and the highest profile (p2) are made current away from, then deleted.
    st.apply(&Event::SpaceEntered {
        space: SpaceId::FIRST,
    });
    st.apply(&Event::ProfileSwitched {
        profile: ProfileId::personal(),
    });
    let p2 = ProfileId::parse("p2")?;
    for event in [
        Event::SpaceRemoved {
            space: SpaceId::from_raw(5),
        },
        Event::ProfileRemoved { profile: p2 },
    ] {
        let p = record(&event, &mut st)?;
        match p.get() {
            Record::Spaces(doc) => assert_eq!(doc.next, 6, "the removed 5 is still counted"),
            Record::Profiles(doc) => assert_eq!(doc.next, 3, "the removed p2 is still counted"),
            other => return Err(format!("{other:?}").into()),
        }
        store.write(|tx| tx.put(&p))?;
    }
    assert_eq!(st.spaces.list().len(), 2);
    assert_eq!(
        store.load_spaces(&clock)?.next_space_id(),
        SpaceId::from_raw(6)
    );
    assert_eq!(
        store.load_profiles(&clock)?.next_profile_id().as_str(),
        "p3"
    );
    drop(store);

    let store = Store::open(dir.path())?;
    assert_eq!(
        store.load_spaces(&clock)?.next_space_id(),
        SpaceId::from_raw(6)
    );
    assert_eq!(
        store.load_profiles(&clock)?.next_profile_id().as_str(),
        "p3"
    );
    assert_eq!(store.load_spaces(&clock)?, st.spaces);
    assert_eq!(store.load_profiles(&clock)?, st.profiles);
    Ok(())
}

#[test]
fn a_row_with_no_mark_loads_with_the_mark_the_list_needs_and_the_mark_is_plain_json() -> Res<()> {
    let dir = tempfile::tempdir()?;
    drop(Store::open(dir.path())?);
    {
        let db = Database::open(file(dir.path()))?;
        let txn = db.begin_write()?;
        // Rows as P5 wrote them before the mark existed.
        txn.open_table(SPACES)?.insert(
            "current",
            br#"{"list":[{"id":1,"name":"Personal","icon":"x"},{"id":4,"name":"Work","icon":"x"}],"current":4}"#
                .as_slice(),
        )?;
        txn.open_table(PROFILES)?.insert(
            "current",
            br#"{"list":[{"id":"personal","name":"Personal"},{"id":"p7","name":"Work"}],"current":"p7"}"#
                .as_slice(),
        )?;
        txn.commit()?;
    }
    let store = Store::open(dir.path())?;
    let clock = FakeClock::new(5);
    let spaces = store.load_spaces(&clock)?;
    assert_eq!(spaces.current(), SpaceId::from_raw(4));
    assert_eq!(spaces.next_space_id(), SpaceId::from_raw(5), "max + 1");
    let profiles = store.load_profiles(&clock)?;
    assert_eq!(profiles.next_profile_id().as_str(), "p8", "max + 1");
    drop(store);

    // A mark that is lower than the list needs, or no number at all, is no better than none; a
    // higher one is kept.
    {
        let db = Database::open(file(dir.path()))?;
        let txn = db.begin_write()?;
        txn.open_table(SPACES)?.insert(
            "current",
            br#"{"list":[{"id":1,"name":"P","icon":"x"},{"id":4,"name":"W","icon":"x"}],"current":1,"next":2}"#
                .as_slice(),
        )?;
        txn.open_table(PROFILES)?.insert(
            "current",
            br#"{"list":[{"id":"p7","name":"W"}],"current":"personal","next":40}"#.as_slice(),
        )?;
        txn.commit()?;
    }
    let store = Store::open(dir.path())?;
    assert_eq!(
        store.load_spaces(&clock)?.next_space_id(),
        SpaceId::from_raw(5)
    );
    assert_eq!(
        store.load_profiles(&clock)?.next_profile_id().as_str(),
        "p40"
    );
    // The row written now carries the mark, next to the fields it always had.
    let mut st = BrowserState::default();
    let p = record(
        &Event::SpaceEntered {
            space: SpaceId::FIRST,
        },
        &mut st,
    )?;
    match p.get() {
        Record::Spaces(doc) => assert_eq!(doc.next, 2),
        other => return Err(format!("{other:?}").into()),
    }
    Ok(())
}

#[test]
fn a_spaces_accent_is_written_and_loaded_back_and_a_row_without_one_loads_with_zero() -> Res<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let clock = FakeClock::new(1);
    let mut st = state();
    let p = record(
        &Event::SpaceEntered {
            space: SpaceId::from_raw(5),
        },
        &mut st,
    )?;
    store.write(|tx| tx.put(&p))?;
    let accents = |spaces: &Spaces| -> Vec<u8> { spaces.list().iter().map(|s| s.accent).collect() };
    assert_eq!(accents(&st.spaces), [1, 2, 5], "the state's own accents");
    assert_eq!(accents(&store.load_spaces(&clock)?), [1, 2, 5]);
    drop(store);

    // A row as it was written before accents existed: every space is neutral. A row with an
    // accent past the last is mended to the last.
    {
        let db = Database::open(file(dir.path()))?;
        let txn = db.begin_write()?;
        txn.open_table(SPACES)?.insert(
            "current",
            br#"{"list":[{"id":1,"name":"Personal","icon":"x","shares_sign_ins":true},{"id":2,"name":"Work","icon":"x","accent":200}],"current":1,"next":3}"#
                .as_slice(),
        )?;
        txn.commit()?;
    }
    let store = Store::open(dir.path())?;
    assert_eq!(accents(&store.load_spaces(&clock)?), [0, 7]);
    Ok(())
}

#[test]
fn setting_an_accent_writes_the_whole_list_and_the_colour_survives_a_reopen() -> Res<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let clock = FakeClock::new(1);
    let mut st = state();
    let accents = |spaces: &Spaces| -> Vec<u8> { spaces.list().iter().map(|s| s.accent).collect() };
    assert_eq!(accents(&st.spaces), [1, 2, 5]);
    // Space 2 (Work) goes to 6; the second event is one past the last colour and is written as the
    // last (the state clamps before the store sees it).
    for (space, accent) in [(2, 6), (5, 200)] {
        let p = record(
            &Event::SpaceAccentSet {
                space: SpaceId::from_raw(space),
                accent,
            },
            &mut st,
        )?;
        assert!(
            matches!(p.get(), Record::Spaces(doc) if doc.list == st.spaces.list()),
            "the whole list of spaces, as the state holds it"
        );
        store.write(|tx| tx.put(&p))?;
    }
    assert_eq!(accents(&st.spaces), [1, 6, 7]);
    assert_eq!(accents(&store.load_spaces(&clock)?), [1, 6, 7]);
    drop(store);
    let store = Store::open(dir.path())?;
    assert_eq!(store.load_spaces(&clock)?, st.spaces, "after a reopen");
    // A colour for a space that is not there changes nothing, and the record is still the list.
    let before = st.spaces.clone();
    let p = record(
        &Event::SpaceAccentSet {
            space: SpaceId::from_raw(99),
            accent: 3,
        },
        &mut st,
    )?;
    assert_eq!(st.spaces, before);
    assert!(matches!(p.get(), Record::Spaces(doc) if doc.list == before.list()));
    Ok(())
}

/// A space's own New Tab sites are written with the list and come back after a reopen: one with
/// sites, one emptied (still its own), one with none.
#[test]
fn a_spaces_own_new_tab_sites_survive_a_reopen_and_so_does_an_emptied_set() -> Res<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let clock = FakeClock::new(1);
    let mut st = state();
    let own = NewTabSites {
        pinned_shortcuts: vec![NewTabShortcut {
            label: "Work".to_owned(),
            url: "https://work.example/".to_owned(),
        }],
        hidden_hosts: std::collections::BTreeSet::from(["gone.example".to_owned()]),
    };
    for (space, sites) in [(2, own.clone()), (5, NewTabSites::default())] {
        let p = record(
            &Event::SpaceNewTabSet {
                space: SpaceId::from_raw(space),
                sites,
            },
            &mut st,
        )?;
        store.write(|tx| tx.put(&p))?;
    }
    drop(store);
    let loaded = Store::open(dir.path())?.load_spaces(&clock)?;
    assert_eq!(loaded, st.spaces);
    let of = |id| {
        loaded
            .get(SpaceId::from_raw(id))
            .and_then(|s| s.new_tab.clone())
    };
    assert_eq!(of(1), None);
    assert_eq!(of(2), Some(own));
    assert_eq!(of(5), Some(NewTabSites::default()));
    Ok(())
}
