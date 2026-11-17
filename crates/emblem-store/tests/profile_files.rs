//! A profile is its own redb file (P5, ADR-003): `<world folder>/Profiles/<id>/emblem.redb`, with
//! Personal being the world's own file. These tests open, refuse, lock and remove such files
//! through the store's public functions, and look at the files with the file system and `redb`
//! directly, so they do not take the store's word for what is on disk.

use std::error::Error;
use std::fs;
use std::path::Path;

use emblem_domain::{Profile, Space, Spaces};
use emblem_primitives::{ProfileId, SpaceId};
use emblem_store::{PROFILE_FORMAT, Persisted, Record, Store, StoreError, profile_folder};
use emblem_testkit::FakeClock;
use redb::{Database, ReadableDatabase, TableDefinition};

type Res<T> = Result<T, Box<dyn Error>>;
type Table = TableDefinition<'static, &'static str, &'static [u8]>;

const META: Table = TableDefinition::new("meta");

fn pid(s: &str) -> ProfileId {
    ProfileId::parse(s).unwrap_or_else(|_| ProfileId::personal())
}

fn file_of(folder: &Path) -> std::path::PathBuf {
    folder.join("emblem.redb")
}

#[test]
fn a_profile_folder_is_inside_the_world_folder_and_personal_is_the_world_folder() {
    let world = Path::new("/w/Emblem (t1)");
    assert_eq!(profile_folder(world, &ProfileId::personal()), world);
    assert_eq!(
        profile_folder(world, &pid("p2")),
        world.join("Profiles").join("p2")
    );
    // Whatever the id, the folder is directly under `Profiles`, which is directly under the world.
    for id in ["p2", "p10", "a-b", "personal-2", "x"] {
        let folder = profile_folder(world, &pid(id));
        assert_eq!(
            folder.parent(),
            Some(world.join("Profiles").as_path()),
            "{id}"
        );
        assert_eq!(
            folder.file_name().and_then(|n| n.to_str()),
            Some(id),
            "{id}"
        );
    }
    // An id is checked text, so there is no way to name a folder with `..` in it.
    assert!(ProfileId::parse("..").is_err());
    assert!(ProfileId::parse("../p2").is_err());
    assert!(ProfileId::parse("p2/x").is_err());
}

#[test]
fn opening_a_profile_makes_its_file_with_the_format_stamp() -> Res<()> {
    let world = tempfile::tempdir()?;
    let store = Store::open_profile(world.path(), &pid("p2"))?;
    let path = file_of(&world.path().join("Profiles").join("p2"));
    assert!(path.is_file(), "{}", path.display());
    // Nothing was made in the world folder itself.
    assert!(!file_of(world.path()).exists());
    drop(store);
    let db = Database::open(&path)?;
    let txn = db.begin_read()?;
    let meta = txn.open_table(META)?;
    let row = meta.get("profile_format")?.ok_or("no stamp")?;
    assert_eq!(row.value(), PROFILE_FORMAT.to_string().as_bytes());
    Ok(())
}

#[test]
fn personal_is_the_worlds_own_file() -> Res<()> {
    let world = tempfile::tempdir()?;
    let store = Store::open_profile(world.path(), &ProfileId::personal())?;
    assert!(file_of(world.path()).is_file());
    assert!(!world.path().join("Profiles").exists());
    // It is the file `Store::open` of the world folder opens: one file, one lock.
    assert_eq!(Store::open(world.path()).err(), Some(StoreError::Locked));
    drop(store);
    assert!(Store::open(world.path()).is_ok());
    Ok(())
}

#[test]
fn a_profile_file_opened_twice_is_refused_and_opens_again_once_the_first_is_dropped() -> Res<()> {
    let world = tempfile::tempdir()?;
    let first = Store::open_profile(world.path(), &pid("p2"))?;
    assert_eq!(
        Store::open_profile(world.path(), &pid("p2")).err(),
        Some(StoreError::Locked)
    );
    // Another profile is another file: no conflict.
    let other = Store::open_profile(world.path(), &pid("p3"))?;
    drop(first);
    assert!(Store::open_profile(world.path(), &pid("p2")).is_ok());
    drop(other);
    Ok(())
}

#[test]
fn a_profile_from_a_newer_emblem_is_refused_and_left_as_it_is() -> Res<()> {
    let world = tempfile::tempdir()?;
    let folder = world.path().join("Profiles").join("p2");
    fs::create_dir_all(&folder)?;
    {
        let db = Database::create(file_of(&folder))?;
        let txn = db.begin_write()?;
        {
            let mut meta = txn.open_table(META)?;
            let newer = (PROFILE_FORMAT + 1).to_string();
            meta.insert("profile_format", newer.as_bytes())?;
        }
        txn.commit()?;
    }
    let before = fs::read(file_of(&folder))?;
    let refused = Store::open_profile(world.path(), &pid("p2"));
    assert_eq!(
        refused.err(),
        Some(StoreError::NewerFormat {
            found: PROFILE_FORMAT + 1,
            supported: PROFILE_FORMAT
        })
    );
    assert_eq!(fs::read(file_of(&folder))?, before, "byte for byte");
    Ok(())
}

/// A profile file with one `Record::Spaces` in it, closed again.
fn profile_with_a_space(world: &Path, id: &str, name: &str) -> Res<()> {
    let store = Store::open_profile(world, &pid(id))?;
    let state = emblem_domain::BrowserState {
        spaces: Spaces::from_parts(
            vec![Space {
                id: SpaceId::FIRST,
                name: name.to_owned(),
                icon: "🏠".to_owned(),
                shares_sign_ins: true,
            }],
            SpaceId::FIRST,
        ),
        ..emblem_domain::BrowserState::default()
    };
    let event = emblem_domain::Event::SpaceRenamed {
        space: SpaceId::FIRST,
        name: name.to_owned(),
    };
    let record: Persisted<Record> =
        Persisted::from_event(&event, &state).ok_or("a space event is persisted")?;
    store.write(|tx| tx.put(&record))?;
    Ok(())
}

#[test]
fn removing_a_profile_deletes_its_file_and_its_folder_and_nothing_else() -> Res<()> {
    let world = tempfile::tempdir()?;
    drop(Store::open(world.path())?);
    profile_with_a_space(world.path(), "p2", "Work")?;
    profile_with_a_space(world.path(), "p3", "School")?;
    let p2 = world.path().join("Profiles").join("p2");
    let p3 = world.path().join("Profiles").join("p3");
    assert!(file_of(&p2).is_file() && file_of(&p3).is_file());

    emblem_store::remove_profile(world.path(), &pid("p2"))?;

    assert!(!p2.exists(), "the folder goes with the file");
    assert!(file_of(&p3).is_file(), "another profile's file stays");
    assert!(file_of(world.path()).is_file(), "the world's file stays");
    assert!(
        world.path().join("Profiles").is_dir(),
        "Profiles itself stays"
    );
    // The other profile still reads back what it had.
    let store = Store::open_profile(world.path(), &pid("p3"))?;
    let spaces = store.load_spaces(&FakeClock::new(0))?;
    assert_eq!(spaces.current_space().name, "School");
    Ok(())
}

#[test]
fn removing_a_profile_that_is_not_there_is_fine() -> Res<()> {
    let world = tempfile::tempdir()?;
    emblem_store::remove_profile(world.path(), &pid("p9"))?;
    assert_eq!(fs::read_dir(world.path())?.count(), 0);
    Ok(())
}

#[test]
fn personal_cannot_be_removed() -> Res<()> {
    let world = tempfile::tempdir()?;
    drop(Store::open(world.path())?);
    let refused = emblem_store::remove_profile(world.path(), &ProfileId::personal());
    assert!(matches!(refused, Err(StoreError::Io(_))), "{refused:?}");
    assert!(file_of(world.path()).is_file());
    // The world's other files are untouched too.
    assert!(world.path().is_dir());
    Ok(())
}

#[test]
fn an_open_profile_is_not_removed() -> Res<()> {
    let world = tempfile::tempdir()?;
    let open = Store::open_profile(world.path(), &pid("p2"))?;
    let refused = emblem_store::remove_profile(world.path(), &pid("p2"));
    assert_eq!(refused.err(), Some(StoreError::Locked));
    assert!(file_of(&world.path().join("Profiles").join("p2")).is_file());
    drop(open);
    emblem_store::remove_profile(world.path(), &pid("p2"))?;
    assert!(!world.path().join("Profiles").join("p2").exists());
    Ok(())
}

#[test]
fn a_profile_folder_that_is_a_link_is_not_followed() -> Res<()> {
    let world = tempfile::tempdir()?;
    let elsewhere = tempfile::tempdir()?;
    // Somebody made `Profiles/p2` a link to a folder that holds an `emblem.redb` of its own.
    drop(Store::open(elsewhere.path())?);
    fs::create_dir_all(world.path().join("Profiles"))?;
    std::os::unix::fs::symlink(elsewhere.path(), world.path().join("Profiles").join("p2"))?;
    let refused = emblem_store::remove_profile(world.path(), &pid("p2"));
    assert!(matches!(refused, Err(StoreError::Io(_))), "{refused:?}");
    assert!(
        file_of(elsewhere.path()).is_file(),
        "what the link points at is untouched"
    );
    Ok(())
}

#[test]
fn a_folder_with_something_else_in_it_loses_the_file_and_stays() -> Res<()> {
    let world = tempfile::tempdir()?;
    profile_with_a_space(world.path(), "p2", "Work")?;
    let folder = world.path().join("Profiles").join("p2");
    fs::write(folder.join("note.txt"), b"mine")?;
    let result = emblem_store::remove_profile(world.path(), &pid("p2"));
    // The data is gone; the folder is not ours to empty, and the error says so.
    assert!(matches!(result, Err(StoreError::Io(_))), "{result:?}");
    assert!(!file_of(&folder).exists());
    assert_eq!(fs::read(folder.join("note.txt"))?, b"mine");
    Ok(())
}

#[test]
fn a_new_profile_file_has_no_spaces_row_and_one_with_a_record_has() -> Res<()> {
    let world = tempfile::tempdir()?;
    let clock = FakeClock::new(0);
    {
        let store = Store::open_profile(world.path(), &pid("p2"))?;
        // No row: the stored spaces are none (the app names a home space after the profile), while
        // `load_spaces` still gives the one default.
        assert_eq!(store.load_spaces_stored(&clock)?, None);
        assert_eq!(store.load_spaces(&clock)?, Spaces::default());
    }
    profile_with_a_space(world.path(), "p2", "Work")?;
    let store = Store::open_profile(world.path(), &pid("p2"))?;
    let stored = store.load_spaces_stored(&clock)?.ok_or("a stored row")?;
    assert_eq!(stored.current_space().name, "Work");
    Ok(())
}

#[test]
fn a_profiles_record_is_the_world_files_and_reads_back_there() -> Res<()> {
    // The registry is written to whatever store it is handed; the app hands it the world's. This
    // checks that the world file keeps it and that a profile's file has the table, empty.
    let world = tempfile::tempdir()?;
    let clock = FakeClock::new(0);
    let state = emblem_domain::BrowserState::default();
    let event = emblem_domain::Event::ProfileAdded {
        profile: Profile {
            id: pid("p2"),
            name: "Work".to_owned(),
        },
    };
    let mut after = state;
    after.apply(&event);
    let record = Persisted::from_event(&event, &after).ok_or("profile events are persisted")?;
    {
        let store = Store::open(world.path())?;
        store.write(|tx| tx.put(&record))?;
    }
    let world_store = Store::open(world.path())?;
    assert_eq!(world_store.load_profiles(&clock)?.list().len(), 2);
    let profile_store = Store::open_profile(world.path(), &pid("p2"))?;
    assert_eq!(profile_store.load_profiles(&clock)?.list().len(), 1);
    Ok(())
}
