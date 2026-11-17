//! The files of the profiles (P5, ADR-003: one redb file per profile).
//!
//! A world has its own folder (`profile_dir`). **Personal is that folder's own file**, so nothing
//! moves for a person who never makes a second profile; every other profile `<id>` has its file at
//! `<world folder>/Profiles/<id>/emblem.redb`. `Store::open_profile` opens either one by the same
//! open path (`Store::open`), so a profile file has the same format stamp, the same lock and the
//! same refusal of a newer file as the world's. `remove_profile` deletes a profile's file and its
//! folder, and nothing else: no recursive delete, and never Personal.
//!
//! The folder of a profile is built from a `ProfileId`, which is checked text (`a-z`, `0-9`, `-`,
//! 1 to 32 characters), so an id cannot name a path outside `Profiles/`.
//!
//! **A removal that failed is not forgotten.** The profile is already gone from the list when its
//! folder is removed, so nothing would ever try again. The app notes the id in
//! `pending-remove.txt` in the world's folder (`note_pending_remove`), and the next launch tries
//! once more (`retry_pending_removes`): single-file removes and `remove_dir` only, like the first
//! try, and only for a line that is a checked `ProfileId` other than Personal.

use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use emblem_primitives::ProfileId;

use crate::{Store, StoreError, io_err, tables};

/// The folder under the world's folder that holds every other profile's folder.
const PROFILES_DIR: &str = "Profiles";

/// The folder of the profile `id` in the world whose folder is `world_dir`: the world's own folder
/// for Personal, `<world_dir>/Profiles/<id>` for any other.
pub fn profile_folder(world_dir: &Path, id: &ProfileId) -> PathBuf {
    if id.is_personal() {
        world_dir.to_path_buf()
    } else {
        world_dir.join(PROFILES_DIR).join(id.as_str())
    }
}

impl Store {
    /// Opens the profile `id` of the world in `world_dir` (the folder is created if it is missing):
    /// Personal is the world's own file, which is `Store::open(world_dir)`, and any other profile's
    /// is `<world_dir>/Profiles/<id>/emblem.redb`. The rules are `open`'s: the file is created
    /// empty and stamped on the first open, a second open of the same profile while the first
    /// `Store` lives is `StoreError::Locked`, and a file stamped by a newer Emblem is refused
    /// untouched (`StoreError::NewerFormat`).
    pub fn open_profile(world_dir: &Path, id: &ProfileId) -> Result<Store, StoreError> {
        Store::open(&profile_folder(world_dir, id))
    }
}

/// Deletes the profile `id` of the world in `world_dir`: its file and its (then empty) folder, with
/// single-file removes and `remove_dir`, never recursively. A profile that is not there is fine.
///
/// It refuses (`StoreError::Io`, nothing deleted):
/// - **Personal**, the world's own file;
/// - a profile folder that is not a plain folder directly inside `Profiles/` (a link is not
///   followed, so a link somebody put there cannot make this delete a file elsewhere).
///
/// A profile that is open (here or in another Emblem) is `StoreError::Locked` and is not deleted:
/// the app switches away from a profile before it deletes it. A folder with something else in it
/// loses the file and stays, and the error says so.
///
/// ADR-003 asks a delete to leave nothing of the profile in the file; a deleted file does that,
/// so there is no compaction.
pub fn remove_profile(world_dir: &Path, id: &ProfileId) -> Result<(), StoreError> {
    if id.is_personal() {
        return Err(StoreError::Io(
            "Personal is the world's own profile and is never removed".to_owned(),
        ));
    }
    let folder = profile_folder(world_dir, id);
    // The folder must be a plain directory (not a link) that sits directly in `Profiles/`.
    let meta = match fs::symlink_metadata(&folder) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(io_err(&e)),
    };
    if !meta.is_dir() || meta.file_type().is_symlink() {
        return Err(StoreError::Io(format!(
            "{} is not a profile folder (a link or a file); nothing was removed",
            folder.display()
        )));
    }
    if folder.parent() != Some(world_dir.join(PROFILES_DIR).as_path()) {
        return Err(StoreError::Io(
            "a profile folder is directly inside Profiles/; nothing was removed".to_owned(),
        ));
    }
    let file = folder.join(tables::FILE_NAME);
    if fs::symlink_metadata(&file).is_ok() {
        // The file is open somewhere: it stays. (Any other way it cannot be opened, a newer
        // format or damage, is no reason to keep a profile the person deleted.)
        if let Err(redb::DatabaseError::DatabaseAlreadyOpen) = redb::Database::open(&file) {
            return Err(StoreError::Locked);
        }
        fs::remove_file(&file).map_err(|e| io_err(&e))?;
    }
    fs::remove_dir(&folder).map_err(|e| io_err(&e))
}

// ---- a removal that failed, tried again at the next launch ---------------------------------------

/// The file in the world's folder that lists the profile folders whose removal failed, one
/// `ProfileId` a line.
pub const PENDING_REMOVE_FILE: &str = "pending-remove.txt";

/// The most ids the list holds (a world has at most 16 profiles, so this is far more than a run
/// can leave behind). What is written and what is read are both cut here.
pub const MAX_PENDING_REMOVES: usize = 64;

/// A list file bigger than this is not ours (64 ids of 32 characters and a line break are under
/// 2.2 KiB): it is not read.
const MAX_PENDING_BYTES: u64 = 4096;

/// The ids `<world_dir>/pending-remove.txt` lists, in order: a line is trimmed, and only a line that
/// is a checked `ProfileId` other than Personal counts (anything else is skipped, and so is an id
/// that is listed twice). No file, an unreadable one or one that is too big is an empty list.
pub fn pending_removes(world_dir: &Path) -> Vec<ProfileId> {
    let Ok(file) = fs::File::open(world_dir.join(PENDING_REMOVE_FILE)) else {
        return Vec::new();
    };
    let Ok(meta) = file.metadata() else {
        return Vec::new();
    };
    if !meta.is_file() || meta.len() > MAX_PENDING_BYTES {
        return Vec::new();
    }
    let mut text = String::new();
    if file
        .take(MAX_PENDING_BYTES)
        .read_to_string(&mut text)
        .is_err()
    {
        return Vec::new();
    }
    let mut ids: Vec<ProfileId> = Vec::new();
    for line in text.lines() {
        let Ok(id) = ProfileId::parse(line.trim()) else {
            continue;
        };
        if id.is_personal() || ids.contains(&id) {
            continue;
        }
        if ids.len() < MAX_PENDING_REMOVES {
            ids.push(id);
        }
    }
    ids
}

/// Writes `ids` as the list (a new file renamed onto the old, so a crash leaves one or the other);
/// an empty list removes the file.
fn write_pending(world_dir: &Path, ids: &[ProfileId]) -> Result<(), StoreError> {
    let path = world_dir.join(PENDING_REMOVE_FILE);
    if ids.is_empty() {
        return match fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(io_err(&e)),
            _ => Ok(()),
        };
    }
    let text: String = ids.iter().map(|id| format!("{id}\n")).collect();
    let tmp = world_dir.join(format!(".{PENDING_REMOVE_FILE}.{}.tmp", std::process::id()));
    fs::write(&tmp, text).map_err(|e| io_err(&e))?;
    fs::rename(&tmp, &path).map_err(|e| {
        // Do not leave the temporary file behind.
        let _gone = fs::remove_file(&tmp);
        io_err(&e)
    })
}

/// Notes that the folder of profile `id` could not be removed, for the next launch to try again.
/// Personal is refused (`StoreError::Io`): it is never removed, so it is never listed. An id that is
/// listed already is not listed twice, and past `MAX_PENDING_REMOVES` an id is not added.
pub fn note_pending_remove(world_dir: &Path, id: &ProfileId) -> Result<(), StoreError> {
    if id.is_personal() {
        return Err(StoreError::Io(
            "Personal is never removed, so it is never listed for removal".to_owned(),
        ));
    }
    let mut ids = pending_removes(world_dir);
    if ids.contains(id) || ids.len() >= MAX_PENDING_REMOVES {
        return Ok(());
    }
    ids.push(id.clone());
    write_pending(world_dir, &ids)
}

/// The launch's one try at what an earlier run could not remove: each listed profile is removed
/// (`remove_profile`), except one `in_use` says the caller has again (a profile of that id exists
/// now, so the note is stale and its folder is not ours to remove): it is dropped from the list
/// without a try. An id stays listed only while its database file is still there after the try (it
/// is tried again at the next launch); a folder that only keeps a stray file of someone else's has
/// no data left and is let go. The list file is rewritten to match, or removed when it is empty.
/// What was tried, in order, with how it went.
pub fn retry_pending_removes(
    world_dir: &Path,
    in_use: impl Fn(&ProfileId) -> bool,
) -> Vec<(ProfileId, Result<(), StoreError>)> {
    let listed = pending_removes(world_dir);
    if listed.is_empty() {
        // A file that lists nothing usable (all lines skipped) is cleared too.
        if world_dir.join(PENDING_REMOVE_FILE).exists() {
            let _cleared = write_pending(world_dir, &[]);
        }
        return Vec::new();
    }
    let mut tried = Vec::new();
    let mut keep = Vec::new();
    for id in listed {
        if in_use(&id) {
            continue;
        }
        let result = remove_profile(world_dir, &id);
        let database = profile_folder(world_dir, &id).join(tables::FILE_NAME);
        if result.is_err() && fs::symlink_metadata(&database).is_ok() {
            keep.push(id.clone());
        }
        tried.push((id, result));
    }
    // A list that cannot be rewritten is tried again next time: nothing is lost by it.
    let _written = write_pending(world_dir, &keep);
    tried
}
