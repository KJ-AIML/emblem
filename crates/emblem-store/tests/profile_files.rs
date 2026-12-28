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
                agent: false,
                accent: 0,
                new_tab: None,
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

#[cfg(unix)]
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

// ---- a removal that failed is tried again at the next launch (P5 F1) -----------------------------

use emblem_store::{
    MAX_PENDING_REMOVES, PENDING_REMOVE_FILE, note_pending_remove, pending_removes,
    retry_pending_removes,
};

fn list_file(world: &Path) -> std::path::PathBuf {
    world.join(PENDING_REMOVE_FILE)
}

#[test]
fn a_folder_that_could_not_be_removed_is_kept_in_a_small_list_in_the_worlds_folder() -> Res<()> {
    let world = tempfile::tempdir()?;
    assert!(pending_removes(world.path()).is_empty(), "no file, no list");
    note_pending_remove(world.path(), &pid("p2"))?;
    note_pending_remove(world.path(), &pid("p7"))?;
    note_pending_remove(world.path(), &pid("p2"))?;
    assert_eq!(
        fs::read_to_string(list_file(world.path()))?,
        "p2\np7\n",
        "one id a line, no id twice"
    );
    assert_eq!(pending_removes(world.path()), [pid("p2"), pid("p7")]);
    // Nothing but that file was made, and no temporary file is left.
    let names: Vec<String> = fs::read_dir(world.path())?
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, [PENDING_REMOVE_FILE]);
    // Personal is never listed.
    let refused = note_pending_remove(world.path(), &ProfileId::personal());
    assert!(matches!(refused, Err(StoreError::Io(_))), "{refused:?}");
    assert_eq!(pending_removes(world.path()), [pid("p2"), pid("p7")]);
    Ok(())
}

#[test]
fn the_next_launch_removes_a_listed_folder_and_the_list_goes_with_the_last_one() -> Res<()> {
    let world = tempfile::tempdir()?;
    drop(Store::open(world.path())?);
    profile_with_a_space(world.path(), "p2", "Work")?;
    let folder = world.path().join("Profiles").join("p2");
    // The removal that failed: the file was open in another Emblem.
    let open = Store::open_profile(world.path(), &pid("p2"))?;
    assert_eq!(
        emblem_store::remove_profile(world.path(), &pid("p2")).err(),
        Some(StoreError::Locked)
    );
    note_pending_remove(world.path(), &pid("p2"))?;

    // The next launch, with the file still open (another Emblem): it fails again and stays listed.
    let tried = retry_pending_removes(world.path(), |_| false);
    assert_eq!(tried.len(), 1);
    assert_eq!(tried[0].0, pid("p2"));
    assert_eq!(tried[0].1, Err(StoreError::Locked));
    assert!(file_of(&folder).is_file());
    assert_eq!(pending_removes(world.path()), [pid("p2")], "still listed");

    // The launch after that, the file free: the folder goes and so does the list.
    drop(open);
    let tried = retry_pending_removes(world.path(), |_| false);
    assert_eq!(tried, [(pid("p2"), Ok(()))]);
    assert!(!folder.exists());
    assert!(
        !list_file(world.path()).exists(),
        "an empty list is no file"
    );
    assert!(file_of(world.path()).is_file(), "the world's file stays");
    // Nothing listed: nothing to do.
    assert!(retry_pending_removes(world.path(), |_| false).is_empty());
    Ok(())
}

#[test]
fn a_line_that_is_not_a_profile_id_is_skipped_and_only_checked_ids_are_removed() -> Res<()> {
    let world = tempfile::tempdir()?;
    drop(Store::open(world.path())?);
    profile_with_a_space(world.path(), "p2", "Work")?;
    profile_with_a_space(world.path(), "p3", "School")?;
    profile_with_a_space(world.path(), "p4", "Other")?;
    // Things that must survive: a folder beside `Profiles`, a file, and the world's own file.
    fs::create_dir_all(world.path().join("keep"))?;
    fs::write(world.path().join("keep").join("x.txt"), b"mine")?;
    fs::write(world.path().join("Profiles").join("loose.txt"), b"mine")?;
    fs::write(
        list_file(world.path()),
        "p2\n\npersonal\n../keep\nKeep\nP3\np 3\n/etc\n..\n  p4  \np2/../p3\n\u{0}\np\u{e9}\n",
    )?;

    // Only `p2` and `p4` are ids (a line is trimmed); `personal` is refused; the rest is skipped.
    assert_eq!(pending_removes(world.path()), [pid("p2"), pid("p4")]);
    let tried = retry_pending_removes(world.path(), |_| false);
    assert_eq!(tried, [(pid("p2"), Ok(())), (pid("p4"), Ok(()))]);

    let profiles = world.path().join("Profiles");
    assert!(!profiles.join("p2").exists() && !profiles.join("p4").exists());
    assert!(file_of(&profiles.join("p3")).is_file(), "p3 was not listed");
    assert!(file_of(world.path()).is_file(), "Personal's file stays");
    assert_eq!(fs::read(world.path().join("keep").join("x.txt"))?, b"mine");
    assert_eq!(fs::read(profiles.join("loose.txt"))?, b"mine");
    Ok(())
}

#[test]
fn a_listed_id_the_caller_still_has_is_not_removed_and_leaves_the_list() -> Res<()> {
    // The id of a profile that exists again (a registry that lost its mark made `p2` anew) must not
    // have its new folder removed by the old note.
    let world = tempfile::tempdir()?;
    profile_with_a_space(world.path(), "p2", "New Work")?;
    note_pending_remove(world.path(), &pid("p2"))?;
    let tried = retry_pending_removes(world.path(), |id| *id == pid("p2"));
    assert!(tried.is_empty(), "not even tried: {tried:?}");
    assert!(file_of(&world.path().join("Profiles").join("p2")).is_file());
    assert!(!list_file(world.path()).exists(), "the old note is dropped");
    Ok(())
}

#[test]
fn a_leftover_that_holds_no_database_any_more_is_not_listed_again() -> Res<()> {
    // A folder with a stray file loses its database and stays: the data is gone, so the retry
    // clears the note instead of keeping it for ever.
    let world = tempfile::tempdir()?;
    profile_with_a_space(world.path(), "p2", "Work")?;
    let folder = world.path().join("Profiles").join("p2");
    fs::write(folder.join("note.txt"), b"mine")?;
    note_pending_remove(world.path(), &pid("p2"))?;
    let tried = retry_pending_removes(world.path(), |_| false);
    assert_eq!(tried.len(), 1);
    assert!(tried[0].1.is_err(), "the folder is not empty");
    assert!(!file_of(&folder).exists());
    assert_eq!(fs::read(folder.join("note.txt"))?, b"mine");
    assert!(!list_file(world.path()).exists());
    Ok(())
}

#[test]
fn the_list_is_bounded_when_it_is_written_and_when_it_is_read() -> Res<()> {
    let world = tempfile::tempdir()?;
    for n in 0..MAX_PENDING_REMOVES + 10 {
        let _ = note_pending_remove(world.path(), &pid(&format!("p{}", n + 2)));
    }
    assert_eq!(pending_removes(world.path()).len(), MAX_PENDING_REMOVES);
    // A file that is not ours (far too big) is not read at all.
    let big: String = (0..5_000).map(|n| format!("p{n}\n")).collect();
    fs::write(list_file(world.path()), big)?;
    assert!(pending_removes(world.path()).is_empty());
    Ok(())
}
