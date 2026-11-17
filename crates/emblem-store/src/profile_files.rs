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

use std::fs;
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
