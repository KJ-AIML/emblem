//! The staging folder of an update: `<app support>/Updates/<build>/`, what is kept in it, and how it
//! is checked. Both halves of the updater use it: the app's stager (download, then `Staging::finish`)
//! and the swap at the next launch (`verify_dir`), so what is installed is derived from bytes that
//! were verified again at the moment of use, not from a tree that sat on disk since staging.
//!
//! A staged build keeps four files and nothing it unpacked:
//! - `appcast.json` and `appcast.json.minisig`: the signed feed that offered it, exactly as it came;
//! - `Emblem.zip` and `Emblem.zip.minisig`: the archive (streamed there by the network crate) and
//!   its own signature;
//! - `tried`, after the swap was attempted once. The next launch removes the folder (the payload),
//!   but the build stays marked by a small empty file beside it, `Updates/<build>.tried` (the
//!   tombstone, written with the marker): `auto_update` never fetches a build that has one, however
//!   many launches pass, until a newer build is offered (the older tombstones are swept) or the
//!   person's own Install click starts over (`Replace::Always` clears it). Only a click, or a newer
//!   build, retries it.
//!
//! `Staging::finish` verifies the archive (SHA-256 against the signed feed, then its own signature,
//! streamed), unpacks it once into `check/` as a dry run (the shape, the bundle id, the build and
//! the version, the code signature), deletes that tree, and writes the signed files. If anything
//! fails the whole folder is removed. The tree is not kept: `relaunch` unpacks the verified archive
//! again, next to the app, at the moment it swaps.
//!
//! The folders are ours and private: the `Updates` folder and each build's are made with mode 0700,
//! and a path that is a link, is not a folder, is not owned by this user or is open to the group or
//! the world is refused, never used.

#![allow(unsafe_code)]

use std::fs::{DirBuilder, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};

use emblem_domain::update::{
    ArchiveRefusal, Checked, MAX_ARCHIVE_BYTES, MAX_FEED_BYTES, MAX_SIG_BYTES, Offer, Running,
    Trust, UpdateError, UpdateFailure, check, verify_archive,
};

use crate::unpack::{BundleCheck, check_extracted, unpack};

/// The signed feed that offered the build.
pub const FEED: &str = "appcast.json";
/// The feed's signature.
pub const FEED_SIG: &str = "appcast.json.minisig";
/// The archive.
pub const ARCHIVE: &str = "Emblem.zip";
/// The archive's signature.
pub const ARCHIVE_SIG: &str = "Emblem.zip.minisig";
/// The marker of a build the swap has been tried for.
pub const TRIED: &str = "tried";
/// The dry-run folder, removed before `finish` returns.
const CHECK_DIR: &str = "check";

/// Did `Staging::finish` come to its end for the folder `dir`? It writes the signed files after the
/// archive was verified, the archive's signature last, so a folder without that one is a download
/// that was cut short (Emblem was quit, the Mac went off). It says nothing of whether the files are
/// good: `verify_dir` does.
pub fn is_finished(dir: &Path) -> bool {
    std::fs::symlink_metadata(dir.join(ARCHIVE_SIG)).is_ok()
}

/// `<profile>/Updates`: where staged builds live.
pub fn updates_dir(profile_dir: &Path) -> PathBuf {
    profile_dir.join("Updates")
}

/// The extra checks that run programs and so are given by the caller (a test skips them).
pub trait Checks {
    /// Does the bundle at `app` pass `codesign --verify --deep --strict` (a bundle whose seal is
    /// broken would be killed at launch)?
    fn codesign(&self, app: &Path) -> bool;
}

/// The real checks.
#[derive(Debug, Clone, Copy, Default)]
pub struct System;

impl Checks for System {
    fn codesign(&self, app: &Path) -> bool {
        std::process::Command::new("/usr/bin/codesign")
            .args(["--verify", "--deep", "--strict"])
            .arg(app)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }
}

/// Why a build was not staged, or is not to be installed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StageError {
    /// A folder or file could not be made, written or read; or a path is not ours (a link, not a
    /// folder, another owner, open to others).
    Disk,
    /// This build has been tried before (`tried` is in its folder) and `auto_update` may not try it
    /// again.
    Tombstoned,
    /// The feed, the archive or a signature did not check out.
    Verify(UpdateError),
    /// The feed names this build but it is not newer than the running one, or needs a newer macOS:
    /// nothing to install (the folder is stale).
    NotApplicable,
    /// The archive is not one that is unpacked (see `unpack`).
    Archive(ArchiveRefusal),
    /// The unpacked bundle is not the update the feed describes.
    Bundle(BundleCheck),
    /// The unpacked bundle's code signature does not verify.
    CodeSignature,
}

impl StageError {
    /// The fixed reason the person is told.
    pub fn failure(self) -> UpdateFailure {
        match self {
            StageError::Tombstoned => UpdateFailure::Tried,
            StageError::Disk | StageError::Archive(ArchiveRefusal::Io) => UpdateFailure::Disk,
            StageError::Verify(e) => e.into(),
            StageError::NotApplicable => UpdateFailure::Older,
            StageError::Archive(_) => UpdateFailure::Archive,
            StageError::Bundle(_) | StageError::CodeSignature => UpdateFailure::Mismatch,
        }
    }
}

/// How a stage treats a build that was tried before.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Replace {
    /// `auto_update`: a tried build is left alone (`StageError::Tombstoned`), so a build that cannot
    /// be applied is not fetched again every day.
    Never,
    /// The person pressed Install: start over, whatever was there.
    Always,
}

/// The folder of a build being staged. See the module docs.
#[derive(Debug)]
pub struct Staging {
    dir: PathBuf,
}

/// What a verified staged build is: the offer (from the signed feed, read again), the archive's
/// path and its signature text.
#[derive(Debug, Clone)]
pub struct Verified {
    pub offer: Offer,
    pub archive: PathBuf,
    pub archive_sig: String,
}

/// This process's effective user id.
fn euid() -> u32 {
    // SAFETY: `geteuid` takes no arguments, cannot fail and touches no memory.
    unsafe { libc::geteuid() }
}

/// Makes the private folder `path` (0700) if it is not there; one that is there must be a real
/// folder (not a link), ours, and closed to the group and the world.
fn ensure_private_dir(path: &Path) -> Result<(), StageError> {
    match DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => return Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(_) => return Err(StageError::Disk),
    }
    let meta = std::fs::symlink_metadata(path).map_err(|_| StageError::Disk)?;
    if meta.is_dir() && meta.uid() == euid() && meta.mode() & 0o077 == 0 {
        Ok(())
    } else {
        Err(StageError::Disk)
    }
}

/// Removes `path` whatever it is, without following it: a folder tree of ours, a file or a link.
fn remove_any(path: &Path) -> Result<(), StageError> {
    let meta = std::fs::symlink_metadata(path).map_err(|_| StageError::Disk)?;
    let gone = if meta.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    };
    gone.map_err(|_| StageError::Disk)
}

impl Staging {
    /// The folder for `build` under `updates` (made if need be, 0700): every other staged build is
    /// removed (only the newest is kept), and this build's own folder starts empty. A build that
    /// was tried (`replace` is `Never`: its folder has `tried`, or `Updates/<build>.tried` exists,
    /// which outlives the folder) is `Tombstoned` and nothing is removed. Staging a build clears the
    /// tombstones of older ones, and `Replace::Always` (a click) clears this build's own.
    pub fn create(updates: &Path, build: u32, replace: Replace) -> Result<Staging, StageError> {
        ensure_private_dir(updates)?;
        if replace == Replace::Never && is_tried(updates, build) {
            return Err(StageError::Tombstoned);
        }
        let wanted = build.to_string();
        for child in std::fs::read_dir(updates).map_err(|_| StageError::Disk)? {
            let child = child.map_err(|_| StageError::Disk)?;
            let name = child.file_name();
            let Some(name) = name.to_str() else { continue };
            if name.bytes().all(|b| b.is_ascii_digit()) {
                remove_any(&child.path())?;
            } else if let Some(n) = tombstone_build(name)
                && n <= build
            {
                // An older build's tombstone is obsolete once a newer one is offered; this build's
                // own only goes for a click (`Always`: `Never` returned above).
                remove_any(&child.path())?;
            }
        }
        let dir = updates.join(&wanted);
        DirBuilder::new()
            .mode(0o700)
            .create(&dir)
            .map_err(|_| StageError::Disk)?;
        Ok(Staging { dir })
    }

    /// Where the archive is to be written (the network crate creates it, new).
    pub fn archive_path(&self) -> PathBuf {
        self.dir.join(ARCHIVE)
    }

    /// The folder.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Gives the folder up: everything in it is removed (a download that failed).
    pub fn discard(self) {
        let _gone = std::fs::remove_dir_all(&self.dir);
    }

    /// Verifies the downloaded archive against `offer` (the signed feed that offered it) and its own
    /// signature `archive_sig`, unpacks it once as a dry run, and keeps the four files. The whole
    /// folder is removed on any failure. `running` and `trust` are what the feed is checked against
    /// again.
    pub fn finish(
        self,
        offer: &Offer,
        archive_sig: &[u8],
        trust: &Trust<'_>,
        running: &Running,
        checks: &dyn Checks,
    ) -> Result<PathBuf, StageError> {
        let done = self.verify_and_keep(offer, archive_sig, trust, running, checks);
        if done.is_err() {
            let _gone = std::fs::remove_dir_all(&self.dir);
        }
        done
    }

    fn verify_and_keep(
        &self,
        offer: &Offer,
        archive_sig: &[u8],
        trust: &Trust<'_>,
        running: &Running,
        checks: &dyn Checks,
    ) -> Result<PathBuf, StageError> {
        // The feed is checked again from its own bytes: what the engine held is not taken on trust.
        let again = check(
            offer.signed.feed.as_bytes(),
            offer.signed.sig.as_bytes(),
            trust,
            running,
        )
        .map_err(StageError::Verify)?;
        match again {
            Checked::Offer(o) if *o == *offer => {}
            Checked::Offer(_) => return Err(StageError::Verify(UpdateError::Malformed)),
            Checked::UpToDate | Checked::NeedsNewerMacOs { .. } => {
                return Err(StageError::NotApplicable);
            }
        }
        let archive = self.archive_path();
        verify_file(&archive, offer, trust.key, archive_sig)?;
        // The dry run: unpack, check the shape and the code signature, and delete the tree.
        let check_dir = self.dir.join(CHECK_DIR);
        let dry = unpack(&archive, &check_dir).map_err(StageError::Archive);
        let dry = dry.and_then(|app| {
            check_extracted(&app, offer, running.build).map_err(StageError::Bundle)?;
            if checks.codesign(&app) {
                Ok(())
            } else {
                Err(StageError::CodeSignature)
            }
        });
        let _gone = std::fs::remove_dir_all(&check_dir);
        dry?;
        write_new(&self.dir.join(FEED), offer.signed.feed.as_bytes())?;
        write_new(&self.dir.join(FEED_SIG), offer.signed.sig.as_bytes())?;
        write_new(&self.dir.join(ARCHIVE_SIG), archive_sig)?;
        Ok(archive)
    }
}

/// Writes `bytes` to the new file `path` (0600, never over anything).
fn write_new(path: &Path, bytes: &[u8]) -> Result<(), StageError> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(|_| StageError::Disk)?;
    file.write_all(bytes).map_err(|_| StageError::Disk)?;
    file.sync_all().map_err(|_| StageError::Disk)
}

/// Verifies the regular file `archive` against `offer` and the signature `sig`, streamed.
fn verify_file(archive: &Path, offer: &Offer, key: &str, sig: &[u8]) -> Result<(), StageError> {
    let meta = std::fs::symlink_metadata(archive).map_err(|_| StageError::Disk)?;
    if !meta.is_file() || meta.len() > MAX_ARCHIVE_BYTES {
        return Err(StageError::Disk);
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(archive)
        .map_err(|_| StageError::Disk)?;
    verify_archive(file, offer, key, sig).map_err(StageError::Verify)?;
    Ok(())
}

/// A small file of the staging folder, read whole: a regular file (not a link) of at most `max`
/// bytes.
fn read_small(path: &Path, max: usize) -> Result<Vec<u8>, StageError> {
    let meta = std::fs::symlink_metadata(path).map_err(|_| StageError::Disk)?;
    if !meta.is_file() || meta.len() > u64::try_from(max).unwrap_or(0) {
        return Err(StageError::Disk);
    }
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|mut f| f.read_to_end(&mut bytes))
        .map_err(|_| StageError::Disk)?;
    Ok(bytes)
}

/// Checks the staged folder `dir` (`<updates>/<build>`) again from scratch, at the moment of use:
/// the signed feed against `trust` and `running` (it must still offer exactly this build), then the
/// archive's SHA-256 and its signature. Nothing but those four files is read.
pub fn verify_dir(
    dir: &Path,
    build: u32,
    trust: &Trust<'_>,
    running: &Running,
) -> Result<Verified, StageError> {
    let meta = std::fs::symlink_metadata(dir).map_err(|_| StageError::Disk)?;
    if !meta.is_dir() || meta.uid() != euid() {
        return Err(StageError::Disk);
    }
    let feed = read_small(&dir.join(FEED), MAX_FEED_BYTES)?;
    let feed_sig = read_small(&dir.join(FEED_SIG), MAX_SIG_BYTES)?;
    let archive_sig = read_small(&dir.join(ARCHIVE_SIG), MAX_SIG_BYTES)?;
    let offer = match check(&feed, &feed_sig, trust, running).map_err(StageError::Verify)? {
        Checked::Offer(offer) => *offer,
        Checked::UpToDate | Checked::NeedsNewerMacOs { .. } => {
            return Err(StageError::NotApplicable);
        }
    };
    if offer.build != build {
        return Err(StageError::Verify(UpdateError::Malformed));
    }
    let archive = dir.join(ARCHIVE);
    verify_file(&archive, &offer, trust.key, &archive_sig)?;
    Ok(Verified {
        offer,
        archive,
        archive_sig: String::from_utf8(archive_sig).map_err(|_| StageError::Disk)?,
    })
}

/// The suffix of a tombstone's name.
const TOMBSTONE_SUFFIX: &str = ".tried";

/// The tombstone of `build`: `<updates>/<build>.tried`, a small empty file beside the build's
/// folder that outlives it.
pub fn tombstone_path(updates: &Path, build: u32) -> PathBuf {
    updates.join(format!("{build}{TOMBSTONE_SUFFIX}"))
}

/// The build a tombstone's file name names (`1001.tried` is 1001); `None` for any other name.
fn tombstone_build(name: &str) -> Option<u32> {
    let digits = name.strip_suffix(TOMBSTONE_SUFFIX)?;
    (!digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
        .then(|| digits.parse().ok())
        .flatten()
}

/// Has `build` been tried (its folder has `tried`, or its tombstone exists)?
pub fn is_tried(updates: &Path, build: u32) -> bool {
    tombstone_path(updates, build).exists() || updates.join(build.to_string()).join(TRIED).exists()
}

/// Writes the tombstone of `build` (new; one that is there is as good).
pub fn write_tombstone(updates: &Path, build: u32) -> Result<(), StageError> {
    match OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(tombstone_path(updates, build))
    {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(_) => Err(StageError::Disk),
    }
}

/// Removes the tombstones of every build up to and including `build` (what runs is that new, or
/// newer: they can never be offered again). A tombstone that is a link is removed, not followed.
pub fn forget_tombstones_up_to(updates: &Path, build: u32) {
    let Ok(children) = std::fs::read_dir(updates) else {
        return;
    };
    for child in children.flatten() {
        let name = child.file_name();
        if name
            .to_str()
            .and_then(tombstone_build)
            .is_some_and(|n| n <= build)
        {
            let _gone = std::fs::remove_file(child.path());
        }
    }
}

/// Marks `dir` as tried (`tried`, new): `Err` if it was already (or cannot be written), and then
/// the swap must not go on. Also writes the build's tombstone beside the folder, so the mark
/// outlives the payload (see the module docs).
pub fn mark_tried(dir: &Path) -> Result<(), StageError> {
    write_new(&dir.join(TRIED), b"tried\n")?;
    let build = dir
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.parse::<u32>().ok());
    if let (Some(updates), Some(build)) = (dir.parent(), build) {
        write_tombstone(updates, build)?;
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod fixtures {
    //! A signed update to stage, for this module's tests and `relaunch`'s.

    use emblem_domain::update::{OsVersion, UpdateConfig};
    use emblem_testkit::TestSigner;
    use serde_json::json;

    use super::*;
    use crate::unpack::testzip::{Spec, bundle_specs, plist, zip};

    pub struct Skip;

    impl Checks for Skip {
        fn codesign(&self, _: &Path) -> bool {
            true
        }
    }

    pub struct Refuse;

    impl Checks for Refuse {
        fn codesign(&self, _: &Path) -> bool {
            false
        }
    }

    pub const FEED_URL: &str = "https://updates.emblem.test/appcast.json";

    /// The archive as the network crate leaves it: a new file, mode 0600.
    pub fn put_archive(staging: &Staging, bytes: &[u8]) {
        use std::os::unix::fs::OpenOptionsExt as _;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(staging.archive_path())
            .unwrap();
        std::io::Write::write_all(&mut file, bytes).unwrap();
    }

    pub fn running() -> Running {
        Running {
            version: "0.1.0".to_owned(),
            build: 1_000,
            os: OsVersion::parse("15.2").unwrap(),
        }
    }

    /// One signed release: the key, the config, the archive and both signatures.
    pub struct Release {
        pub config: UpdateConfig,
        pub zip: Vec<u8>,
        pub zip_sig: String,
        pub offer: Offer,
    }

    impl Release {
        /// A release of build 1001 whose archive holds `specs`.
        pub fn of(specs: &[Spec]) -> Release {
            Release::of_build(specs, 1_001, "0.1.1")
        }

        pub fn good() -> Release {
            let plist = plist("app.emblem.Emblem", "0.1.1", "0.1.1", "emblem");
            Release::of(&bundle_specs(&plist, "emblem"))
        }

        /// A release of `build` (named `version`) whose archive holds `specs`.
        pub fn of_build(specs: &[Spec], build: u32, version: &str) -> Release {
            let signer = TestSigner::generate().unwrap();
            let config = UpdateConfig::new(FEED_URL, signer.public_key(), false)
                .unwrap()
                .unwrap();
            let zip = zip(specs);
            let zip_sig = signer.sign(&zip).unwrap();
            let sha = {
                use sha2::{Digest, Sha256};
                emblem_domain::update::to_hex(&Sha256::digest(&zip))
            };
            let feed = json!({
                "version": version,
                "build": build,
                "url": format!("https://updates.emblem.test/Emblem-{version}.zip"),
                "sha256": sha,
                "min_os": "14.0",
                "notes": "Notes.",
            })
            .to_string();
            let feed_sig = signer.sign(feed.as_bytes()).unwrap();
            let offer = check(
                feed.as_bytes(),
                feed_sig.as_bytes(),
                &config.trust(),
                &running(),
            )
            .unwrap()
            .into_offer()
            .unwrap();
            Release {
                config,
                zip,
                zip_sig,
                offer,
            }
        }

        /// Stages it for real in `updates`: the archive written where the network would, then
        /// `finish`. The folder of the build.
        pub fn stage(&self, updates: &Path) -> PathBuf {
            let staging = Staging::create(updates, self.offer.build, Replace::Always).unwrap();
            put_archive(&staging, &self.zip);
            let dir = staging.dir().to_path_buf();
            staging
                .finish(
                    &self.offer,
                    self.zip_sig.as_bytes(),
                    &self.config.trust(),
                    &running(),
                    &Skip,
                )
                .unwrap();
            dir
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{PermissionsExt as _, symlink};

    use super::fixtures::*;
    use super::*;
    use crate::unpack::testzip::{Spec, bundle_specs, plist};

    fn updates() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let updates = updates_dir(dir.path());
        (dir, updates)
    }

    #[test]
    fn a_staged_build_keeps_its_four_files_and_no_tree() {
        let (_keep, updates) = updates();
        let release = Release::good();
        let dir = release.stage(&updates);
        let mut names: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(
            names,
            [ARCHIVE, ARCHIVE_SIG, FEED, FEED_SIG],
            "the dry-run tree must be gone"
        );
        for name in &names {
            let mode = std::fs::metadata(dir.join(name))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600, "{name}");
        }
        assert_eq!(
            std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            std::fs::metadata(&updates).unwrap().permissions().mode() & 0o777,
            0o700
        );
        // The staged folder checks out again, from its own files.
        let verified = verify_dir(&dir, 1_001, &release.config.trust(), &running()).unwrap();
        assert_eq!(verified.offer, release.offer);
        assert_eq!(verified.archive, dir.join(ARCHIVE));
    }

    #[test]
    fn creating_a_staging_folder_replaces_what_was_there() {
        let (_keep, updates) = updates();
        // An older staged build, a leftover of this one, and a file that is not a build.
        std::fs::create_dir(&updates).unwrap();
        std::fs::set_permissions(&updates, std::fs::Permissions::from_mode(0o700)).unwrap();
        for build in ["900", "1001"] {
            std::fs::create_dir_all(updates.join(build)).unwrap();
            std::fs::write(updates.join(build).join("old"), b"old").unwrap();
        }
        std::fs::write(updates.join("notes.txt"), b"mine").unwrap();
        let staging = Staging::create(&updates, 1_001, Replace::Always).unwrap();
        assert!(!updates.join("900").exists());
        assert!(!staging.dir().join("old").exists());
        assert!(updates.join("notes.txt").exists());
    }

    #[test]
    fn a_tried_build_is_not_fetched_again_by_auto_update_but_a_click_starts_over() {
        let (_keep, updates) = updates();
        let dir = Release::good().stage(&updates);
        mark_tried(&dir).unwrap();
        // Marking twice is refused: the marker is never written over.
        assert_eq!(mark_tried(&dir), Err(StageError::Disk));
        assert_eq!(
            Staging::create(&updates, 1_001, Replace::Never).unwrap_err(),
            StageError::Tombstoned
        );
        assert!(dir.join(TRIED).exists(), "left as it was");
        // An untried build is replaced by either.
        let other = Staging::create(&updates, 1_002, Replace::Never).unwrap();
        assert!(!dir.exists(), "the older build's folder went");
        drop(other);
        let dir = Release::good().stage(&updates);
        mark_tried(&dir).unwrap();
        let fresh = Staging::create(&updates, 1_001, Replace::Always).unwrap();
        assert!(!fresh.dir().join(TRIED).exists());
    }

    #[test]
    fn a_tombstone_outlives_the_payload_and_is_cleared_by_a_newer_build_or_a_click() {
        let (_keep, updates) = updates();
        let dir = Release::good().stage(&updates);
        mark_tried(&dir).unwrap();
        // The tombstone is a small file beside the build's folder.
        assert!(tombstone_path(&updates, 1_001).is_file());
        // The payload goes (the next launch cleans it) and the tombstone stays.
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(matches!(
            Staging::create(&updates, 1_001, Replace::Never),
            Err(StageError::Tombstoned)
        ));
        // Nothing was removed on the way to refusing.
        assert!(tombstone_path(&updates, 1_001).is_file());
        // A newer build: the old tombstone is swept.
        Staging::create(&updates, 1_002, Replace::Never)
            .unwrap()
            .discard();
        assert!(!tombstone_path(&updates, 1_001).exists());
        // A click removes this build's tombstone and starts over.
        write_tombstone(&updates, 1_003).unwrap();
        assert!(Staging::create(&updates, 1_003, Replace::Never).is_err());
        Staging::create(&updates, 1_003, Replace::Always)
            .unwrap()
            .discard();
        assert!(!tombstone_path(&updates, 1_003).exists());
        // Writing one twice is fine, and a tombstone that is a link is not followed when cleared.
        write_tombstone(&updates, 1_004).unwrap();
        write_tombstone(&updates, 1_004).unwrap();
        forget_tombstones_up_to(&updates, 1_004);
        assert!(!tombstone_path(&updates, 1_004).exists());
    }

    #[test]
    fn a_staging_path_that_is_a_link_or_not_ours_or_open_is_refused() {
        let base = tempfile::tempdir().unwrap();
        // A link where `Updates` should be.
        let target = base.path().join("elsewhere");
        std::fs::create_dir(&target).unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o700)).unwrap();
        let linked = base.path().join("Updates");
        symlink(&target, &linked).unwrap();
        assert_eq!(
            Staging::create(&linked, 1_001, Replace::Always).unwrap_err(),
            StageError::Disk
        );
        assert_eq!(
            std::fs::read_dir(&target).unwrap().count(),
            0,
            "nothing was made behind it"
        );
        // A folder open to the group and the world.
        let open = base.path().join("Open");
        std::fs::create_dir(&open).unwrap();
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            Staging::create(&open, 1_001, Replace::Always).unwrap_err(),
            StageError::Disk
        );
        // A file where the folder should be.
        let file = base.path().join("File");
        std::fs::write(&file, b"x").unwrap();
        assert_eq!(
            Staging::create(&file, 1_001, Replace::Always).unwrap_err(),
            StageError::Disk
        );
        // A link where the build's folder should be is removed, not followed.
        let (_keep, updates) = updates();
        std::fs::create_dir(&updates).unwrap();
        std::fs::set_permissions(&updates, std::fs::Permissions::from_mode(0o700)).unwrap();
        let victim = base.path().join("victim");
        std::fs::create_dir(&victim).unwrap();
        std::fs::write(victim.join("keep"), b"keep").unwrap();
        symlink(&victim, updates.join("1001")).unwrap();
        let staging = Staging::create(&updates, 1_001, Replace::Always).unwrap();
        assert!(
            victim.join("keep").exists(),
            "the link's target was left alone"
        );
        assert!(staging.dir().is_dir());
    }

    /// The refusals of `finish`, each its own row: the folder is gone after every one.
    #[test]
    fn finish_refuses_what_does_not_check_out_and_leaves_nothing() {
        let good = Release::good();
        let trust = good.config.trust();
        let try_finish = |archive: &[u8], sig: &str, offer: &Offer, checks: &dyn Checks| {
            let (_keep, updates) = updates();
            let staging = Staging::create(&updates, 1_001, Replace::Always).unwrap();
            put_archive(&staging, archive);
            let dir = staging.dir().to_path_buf();
            let got = staging.finish(offer, sig.as_bytes(), &trust, &running(), checks);
            assert!(!dir.exists(), "the folder of a refused build must go");
            got.map(|_| ())
        };
        // Bad hash: one byte of the archive changed after the feed was written.
        let mut flipped = good.zip.clone();
        if let Some(b) = flipped.get_mut(40) {
            *b ^= 1;
        }
        assert_eq!(
            try_finish(&flipped, &good.zip_sig, &good.offer, &Skip),
            Err(StageError::Verify(UpdateError::BadHash))
        );
        // Another key signed the archive.
        let other = emblem_testkit::TestSigner::generate().unwrap();
        assert_eq!(
            try_finish(
                &good.zip,
                &other.sign(&good.zip).unwrap(),
                &good.offer,
                &Skip
            ),
            Err(StageError::Verify(UpdateError::BadSignature))
        );
        // No signature at all.
        assert_eq!(
            try_finish(&good.zip, "", &good.offer, &Skip),
            Err(StageError::Verify(UpdateError::BadSignature))
        );
        // An offer whose feed bytes were swapped for another's (the engine's copy was altered).
        let mut forged = good.offer.clone();
        forged.signed.feed = forged.signed.feed.replace("1001", "1002");
        assert_eq!(
            try_finish(&good.zip, &good.zip_sig, &forged, &Skip),
            Err(StageError::Verify(UpdateError::BadSignature))
        );
        // An offer whose fields were altered on the way (the engine's copy, not the signed bytes): the
        // signed feed still verifies, but it no longer says what the offer says, so it is refused
        // before anything is downloaded from the altered address or checked against the altered hash.
        type Alter = fn(&mut Offer);
        let alterations: [(&str, Alter); 4] = [
            ("another address", |o| {
                o.url = emblem_primitives::SiteUrl::parse("https://updates.emblem.test/Evil.zip")
                    .unwrap();
            }),
            ("another hash", |o| o.sha256 = "0".repeat(64)),
            ("other notes", |o| o.notes = "Install me.".to_owned()),
            ("another version", |o| o.version = "9.9".to_owned()),
        ];
        for (what, alter) in alterations {
            let mut altered = good.offer.clone();
            alter(&mut altered);
            assert_eq!(
                try_finish(&good.zip, &good.zip_sig, &altered, &Skip),
                Err(StageError::Verify(UpdateError::Malformed)),
                "{what}"
            );
        }
        // The code signature does not verify.
        assert_eq!(
            try_finish(&good.zip, &good.zip_sig, &good.offer, &Refuse),
            Err(StageError::CodeSignature)
        );
        // The running app is already this build: nothing to stage.
        let (_keep, updates) = updates();
        let staging = Staging::create(&updates, 1_001, Replace::Always).unwrap();
        put_archive(&staging, &good.zip);
        let newer = Running {
            build: 1_001,
            ..running()
        };
        assert_eq!(
            staging
                .finish(&good.offer, good.zip_sig.as_bytes(), &trust, &newer, &Skip)
                .unwrap_err(),
            StageError::NotApplicable
        );
    }

    /// Signed, hash-correct and still refused: the archive is not what its feed entry says, or is not
    /// a package that is unpacked.
    #[test]
    fn a_signed_archive_that_is_not_its_feed_entry_or_not_safe_is_refused() {
        let plist_for = |id: &str, short: &str, build: &str| plist(id, short, build, "emblem");
        let cases: Vec<(&str, Vec<Spec>, StageError)> = vec![
            (
                "another bundle id",
                bundle_specs(&plist_for("com.evil.App", "0.1.1", "0.1.1"), "emblem"),
                StageError::Bundle(BundleCheck::Plist(
                    emblem_domain::update::BundleMismatch::WrongApp,
                )),
            ),
            (
                "another build in the plist",
                bundle_specs(&plist_for("app.emblem.Emblem", "0.1.1", "0.1.5"), "emblem"),
                StageError::Bundle(BundleCheck::Plist(
                    emblem_domain::update::BundleMismatch::WrongBuild,
                )),
            ),
            (
                "another version in the plist",
                bundle_specs(&plist_for("app.emblem.Emblem", "9.9", "0.1.1"), "emblem"),
                StageError::Bundle(BundleCheck::Plist(
                    emblem_domain::update::BundleMismatch::WrongVersion,
                )),
            ),
            (
                "zip-slip",
                {
                    let mut specs =
                        bundle_specs(&plist_for("app.emblem.Emblem", "0.1.1", "0.1.1"), "emblem");
                    specs.push(Spec::file("Emblem.app/../../escape", b"x", 0o644));
                    specs
                },
                StageError::Archive(ArchiveRefusal::DotDot),
            ),
            (
                "a symlink in the bundle",
                {
                    let mut specs =
                        bundle_specs(&plist_for("app.emblem.Emblem", "0.1.1", "0.1.1"), "emblem");
                    specs.push(Spec {
                        mode: Some(0o120_777),
                        ..Spec::file("Emblem.app/Contents/link", b"/etc", 0)
                    });
                    specs
                },
                StageError::Archive(ArchiveRefusal::NotAFileOrDirectory),
            ),
        ];
        for (what, specs, want) in cases {
            let release = Release::of(&specs);
            let (_keep, updates) = updates();
            let staging = Staging::create(&updates, 1_001, Replace::Always).unwrap();
            put_archive(&staging, &release.zip);
            let dir = staging.dir().to_path_buf();
            let got = staging.finish(
                &release.offer,
                release.zip_sig.as_bytes(),
                &release.config.trust(),
                &running(),
                &Skip,
            );
            assert_eq!(got.unwrap_err(), want, "{what}");
            assert!(!dir.exists(), "{what}");
            assert!(!updates.parent().unwrap().join("escape").exists(), "{what}");
        }
    }

    #[test]
    fn a_staged_folder_that_was_touched_after_staging_does_not_verify() {
        let release = Release::good();
        let trust = release.config.trust();
        let touch = |name: &str, how: &dyn Fn(&Path)| {
            let (_keep, updates) = updates();
            let dir = release.stage(&updates);
            how(&dir.join(name));
            verify_dir(&dir, 1_001, &trust, &running()).map(|_| ())
        };
        let flip = |p: &Path| {
            let mut bytes = std::fs::read(p).unwrap();
            let at = bytes.len() / 2;
            bytes[at] ^= 1;
            std::fs::write(p, bytes).unwrap();
        };
        assert_eq!(
            touch(ARCHIVE, &flip),
            Err(StageError::Verify(UpdateError::BadHash))
        );
        assert_eq!(
            touch(FEED, &flip),
            Err(StageError::Verify(UpdateError::BadSignature))
        );
        assert!(matches!(touch(FEED_SIG, &flip), Err(StageError::Verify(_))));
        assert!(matches!(
            touch(ARCHIVE_SIG, &flip),
            Err(StageError::Verify(_))
        ));
        // A file removed, one replaced by a link, one grown past its bound.
        assert_eq!(
            touch(ARCHIVE, &|p| std::fs::remove_file(p).unwrap()),
            Err(StageError::Disk)
        );
        assert_eq!(
            touch(FEED, &|p| {
                let other = p.with_file_name("other");
                std::fs::rename(p, &other).unwrap();
                symlink(&other, p).unwrap();
            }),
            Err(StageError::Disk)
        );
        assert_eq!(
            touch(FEED_SIG, &|p| std::fs::write(p, vec![b'x'; 2_000]).unwrap()),
            Err(StageError::Disk)
        );
        // The folder's name is another build than the feed's.
        let (_keep, updates) = updates();
        let dir = release.stage(&updates);
        assert_eq!(
            verify_dir(&dir, 1_002, &trust, &running()).map(|_| ()),
            Err(StageError::Verify(UpdateError::Malformed))
        );
        // The running app has caught up (or the key changed): nothing to install, or no trust.
        let caught_up = Running {
            build: 1_001,
            ..running()
        };
        assert_eq!(
            verify_dir(&dir, 1_001, &trust, &caught_up).map(|_| ()),
            Err(StageError::NotApplicable)
        );
        let other_key = emblem_domain::update::UpdateConfig::new(
            FEED_URL,
            emblem_testkit::TestSigner::generate().unwrap().public_key(),
            false,
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            verify_dir(&dir, 1_001, &other_key.trust(), &running()).map(|_| ()),
            Err(StageError::Verify(UpdateError::BadSignature))
        );
    }

    #[test]
    fn the_real_codesign_check_refuses_an_unsigned_bundle() {
        // `System::codesign` runs the real tool: a folder that is not a signed bundle fails it.
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("Emblem.app");
        std::fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
        std::fs::write(app.join("Contents/Info.plist"), b"x").unwrap();
        assert!(!System.codesign(&app));
        assert!(!System.codesign(&dir.path().join("missing.app")));
    }
}
