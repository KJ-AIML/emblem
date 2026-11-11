//! The swap: at launch, a staged update is checked again, unpacked next to the app and exchanged
//! for it, and the new app is opened. This is the part that can brick an install, so it refuses
//! rather than guesses: every step that can fail leaves the old bundle exactly as it was, the staged
//! build marked as tried so it is never tried again, and the app starting as it always did.
//!
//! `apply_staged` runs very early (before any window or store), and only when the caller says it
//! may: from inside an installed `.app` bundle, in the real world, never in a test world or from an
//! unbundled binary (the app's `updater` decides; nothing in a test may touch a real bundle). It
//! never restarts a running session: it is the launch that does the swap and the relaunch.
//!
//! The steps, in order (each failing one is `Applied::Refused` and nothing changed):
//! 1. the newest staged build under `Updates/` is chosen; older ones, and a build that is not newer
//!    than the running one, are removed; a build that was already tried (`tried`) is removed;
//! 2. a private folder is made next to the app, on the same volume (it is the proof that the
//!    folder the app is in is writable; if it cannot be made nothing else is done and the app just
//!    starts);
//! 3. the staged folder is verified again from its own files: the signed feed against the key,
//!    then the archive's SHA-256 and signature (`staged::verify_dir`), so what is swapped in comes
//!    from bytes checked at the moment of use;
//! 4. the build is marked tried before anything changes, and if that cannot be written nothing goes
//!    on, so a build can never be applied twice;
//! 5. the verified archive is unpacked into the private folder (`unpack`: the same limits as at
//!    staging), its plist is checked against the feed entry, and its code signature verified;
//! 6. the new bundle and the app are **exchanged in one atomic step** (`renamex_np` with
//!    `RENAME_SWAP`): there is never a moment with no working bundle at the app's path; the call
//!    either swaps or does nothing;
//! 7. the old bundle, now in the private folder, is kept as `<name>.previous` beside the app (the
//!    one from the update before it is removed), so a bad update can be undone by hand; if that
//!    cannot be done the old bundle stays in the private folder, which is then not removed.
//!
//! The old bundle is kept beside the app and not under `Updates/` because that is the one place that
//! is on the app's volume for certain, so the last step is a rename that cannot half-succeed; the
//! name has no `.app` ending, so Launch Services does not see a second Emblem.

#![allow(unsafe_code)]

use std::ffi::{CString, OsStr, OsString};
use std::io;
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _};
use std::path::{Path, PathBuf};

use emblem_domain::update::{ArchiveRefusal, Running, Trust, UpdateFailure};

use crate::staged::{self, Checks, StageError, System};
use crate::unpack::{self, check_extracted};

/// What `apply_staged` did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Applied {
    /// No staged update, or one that cannot be used (the folder is not writable, nothing newer):
    /// the app starts as it is.
    Nothing,
    /// A build was not installed, and why. The old bundle is intact; the build is marked tried.
    Refused { build: u32, why: UpdateFailure },
    /// The new bundle is in place at the app's path: relaunch it and exit.
    Installed { build: u32 },
}

/// What the swap needs from the system, so a test can make any one step fail.
pub trait Ops {
    /// A new private folder (0700) in `parent` for `build`: it fails when `parent` is not writable.
    fn make_temp_dir(&self, parent: &Path, build: u32) -> io::Result<PathBuf>;
    /// `unpack`: the archive into the new folder `into`; the bundle's path.
    fn unpack(&self, archive: &Path, into: &Path) -> Result<PathBuf, ArchiveRefusal>;
    /// Does the bundle pass `codesign --verify --deep --strict`?
    fn codesign(&self, app: &Path) -> bool;
    /// Exchanges the two folders in one atomic step.
    fn swap(&self, new: &Path, current: &Path) -> io::Result<()>;
    /// Moves the old bundle to `previous` (which is not there).
    fn keep_previous(&self, old: &Path, previous: &Path) -> io::Result<()>;
}

/// The real operations.
#[derive(Debug, Clone, Copy, Default)]
pub struct RealOps;

impl Ops for RealOps {
    fn make_temp_dir(&self, parent: &Path, build: u32) -> io::Result<PathBuf> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = parent.join(format!(
            ".emblem-update-{build}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::DirBuilder::new().mode(0o700).create(&dir)?;
        Ok(dir)
    }

    fn unpack(&self, archive: &Path, into: &Path) -> Result<PathBuf, ArchiveRefusal> {
        unpack::unpack(archive, into)
    }

    fn codesign(&self, app: &Path) -> bool {
        System.codesign(app)
    }

    fn swap(&self, new: &Path, current: &Path) -> io::Result<()> {
        swap_directories(new, current)
    }

    fn keep_previous(&self, old: &Path, previous: &Path) -> io::Result<()> {
        std::fs::rename(old, previous)
    }
}

/// `Ops` that are the real ones except that the codesign check is skipped: for tests of trees that
/// are not signed bundles.
#[cfg(test)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Unsigned;

#[cfg(test)]
impl Ops for Unsigned {
    fn make_temp_dir(&self, parent: &Path, build: u32) -> io::Result<PathBuf> {
        RealOps.make_temp_dir(parent, build)
    }
    fn unpack(&self, archive: &Path, into: &Path) -> Result<PathBuf, ArchiveRefusal> {
        RealOps.unpack(archive, into)
    }
    fn codesign(&self, _: &Path) -> bool {
        true
    }
    fn swap(&self, new: &Path, current: &Path) -> io::Result<()> {
        RealOps.swap(new, current)
    }
    fn keep_previous(&self, old: &Path, previous: &Path) -> io::Result<()> {
        RealOps.keep_previous(old, previous)
    }
}

/// What a launch knows about the app it runs.
#[derive(Debug, Clone, Copy)]
pub struct Install<'a> {
    /// The running bundle: `…/Emblem.app`.
    pub target: &'a Path,
    /// `<profile>/Updates`.
    pub updates: &'a Path,
    /// The key and the feed's host the staged feed is checked against again.
    pub trust: Trust<'a>,
    /// The running app.
    pub running: &'a Running,
}

/// `…/X.app` for an executable at `…/X.app/Contents/MacOS/<name>`; `None` for any other layout.
pub fn bundle_path(exe: &Path) -> Option<PathBuf> {
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    let app = contents.parent()?;
    let ok = macos.file_name() == Some(OsStr::new("MacOS"))
        && contents.file_name() == Some(OsStr::new("Contents"))
        && app.extension() == Some(OsStr::new("app"));
    ok.then(|| app.to_path_buf())
}

/// This process's effective user id.
fn euid() -> u32 {
    // SAFETY: `geteuid` takes no arguments, cannot fail and touches no memory.
    unsafe { libc::geteuid() }
}

/// The digit-named folders of `updates` (staged builds), newest first. `None` when `updates` is not
/// our private folder (a link, another owner, open to others): nothing in it is used.
fn staged_builds(updates: &Path) -> Option<Vec<(u32, PathBuf)>> {
    let meta = std::fs::symlink_metadata(updates).ok()?;
    if !meta.is_dir() || meta.uid() != euid() || meta.mode() & 0o077 != 0 {
        return None;
    }
    let mut found = Vec::new();
    for child in std::fs::read_dir(updates).ok()?.flatten() {
        let name = child.file_name();
        let Some(build) = name.to_str().and_then(|n| {
            n.bytes()
                .all(|b| b.is_ascii_digit())
                .then(|| n.parse::<u32>().ok())
                .flatten()
        }) else {
            continue;
        };
        found.push((build, child.path()));
    }
    found.sort_by_key(|(build, _)| std::cmp::Reverse(*build));
    Some(found)
}

/// Removes the staged folder `dir` (a folder of ours, or a link or file named like one, without
/// following it).
fn remove_staged(dir: &Path) {
    if let Ok(meta) = std::fs::symlink_metadata(dir) {
        let _gone = if meta.is_dir() {
            std::fs::remove_dir_all(dir)
        } else {
            std::fs::remove_file(dir)
        };
    }
}

/// Applies the newest staged update if there is one that checks out (see the module docs). The
/// caller has already decided that it may (a real world, an installed bundle).
pub fn apply_staged(install: &Install<'_>, ops: &dyn Ops) -> Applied {
    // A panic anywhere in here is a refusal to swap, not a crash: nothing has been exchanged
    // before the last step, and that step is one system call.
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| apply(install, ops)))
        .unwrap_or(Applied::Nothing)
}

fn apply(install: &Install<'_>, ops: &dyn Ops) -> Applied {
    let Some(builds) = staged_builds(install.updates) else {
        return Applied::Nothing;
    };
    let Some(((build, dir), older)) = builds.split_first().map(|(a, b)| (a.clone(), b)) else {
        return Applied::Nothing;
    };
    for (_, stale) in older {
        remove_staged(stale);
    }
    // Nothing newer than what runs, or a build already tried: clean up, start as always.
    if build <= install.running.build || dir.join(staged::TRIED).exists() {
        remove_staged(&dir);
        return Applied::Nothing;
    }
    let Some(parent) = install.target.parent() else {
        return Applied::Nothing;
    };
    // A private folder beside the app: the proof that its folder takes a rename.
    let Ok(temp) = ops.make_temp_dir(parent, build) else {
        return Applied::Nothing;
    };
    let outcome = swap_in(install, ops, build, &dir, &temp);
    match outcome {
        // Installed, the old bundle kept: the private folder is empty and goes. If the old bundle
        // could not be kept it is in there and the folder stays.
        Step::Installed { kept } => {
            if kept {
                let _gone = std::fs::remove_dir_all(&temp);
            }
            remove_staged(&dir);
            Applied::Installed { build }
        }
        Step::Nothing => {
            let _gone = std::fs::remove_dir_all(&temp);
            remove_staged(&dir);
            Applied::Nothing
        }
        Step::Refused(why) => {
            let _gone = std::fs::remove_dir_all(&temp);
            Applied::Refused { build, why }
        }
    }
}

/// How the steps after the private folder ended.
enum Step {
    Installed { kept: bool },
    Nothing,
    Refused(UpdateFailure),
}

fn swap_in(install: &Install<'_>, ops: &dyn Ops, build: u32, dir: &Path, temp: &Path) -> Step {
    // 3. Verified again, from the staged files, now.
    let verified = match staged::verify_dir(dir, build, &install.trust, install.running) {
        Ok(verified) => verified,
        Err(StageError::NotApplicable) => return Step::Nothing,
        Err(e) => {
            let _marked = staged::mark_tried(dir);
            return Step::Refused(e.failure());
        }
    };
    // 4. Marked before anything changes: if it cannot be, nothing goes on.
    if staged::mark_tried(dir).is_err() {
        return Step::Refused(UpdateFailure::Disk);
    }
    // 5. Unpacked fresh, from the verified archive, beside the app.
    let new_root = temp.join("new");
    let app = match ops.unpack(&verified.archive, &new_root) {
        Ok(app) => app,
        Err(e) => return Step::Refused(StageError::Archive(e).failure()),
    };
    if check_extracted(&app, &verified.offer, install.running.build).is_err() {
        return Step::Refused(UpdateFailure::Mismatch);
    }
    if !ops.codesign(&app) {
        return Step::Refused(UpdateFailure::Mismatch);
    }
    // 6. The exchange: one atomic step, or nothing.
    if ops.swap(&app, install.target).is_err() {
        return Step::Refused(UpdateFailure::Disk);
    }
    // 7. The old bundle is in `app` now: keep it beside the app.
    let kept = keep_previous(ops, &app, install.target);
    Step::Installed { kept }
}

/// Keeps the old bundle at `old` as `<target>.previous` beside the target, replacing the one the
/// update before kept (only a folder that is not a link). `true` when it is kept.
fn keep_previous(ops: &dyn Ops, old: &Path, target: &Path) -> bool {
    let Some(name) = target.file_name() else {
        return false;
    };
    let mut previous_name = OsString::from(name);
    previous_name.push(".previous");
    let previous = target.with_file_name(previous_name);
    if let Ok(meta) = std::fs::symlink_metadata(&previous)
        && (!meta.is_dir() || std::fs::remove_dir_all(&previous).is_err())
    {
        return false;
    }
    ops.keep_previous(old, &previous).is_ok()
}

/// Exchanges the folders `a` and `b` in one atomic step (`renamex_np` with `RENAME_SWAP`): both
/// must exist and be on one volume that supports it (APFS does). Either they are exchanged or
/// nothing changed.
pub fn swap_directories(a: &Path, b: &Path) -> io::Result<()> {
    let to_c = |p: &Path| {
        CString::new(p.as_os_str().as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "a path with a NUL"))
    };
    let (a, b) = (to_c(a)?, to_c(b)?);
    // SAFETY: `a` and `b` are NUL-terminated C strings that live until after the call, and
    // `renamex_np` only reads them; the flag is the documented `RENAME_SWAP`.
    let rc = unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_SWAP) };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Opens the new app (`open -n <target> --args <args>`): a new instance, with the arguments the old
/// one was started with (`--world`, flags). The caller exits right after; the old process never
/// opened the profile, so the new one finds no lock held.
pub fn relaunch(target: &Path, args: &[OsString]) -> io::Result<()> {
    relaunch_command(target, args).spawn().map(drop)
}

/// The command `relaunch` runs: `/usr/bin/open -n <target> [--args <args>...]`, with no input and
/// no output.
pub fn relaunch_command(target: &Path, args: &[OsString]) -> std::process::Command {
    let mut open = std::process::Command::new("/usr/bin/open");
    open.arg("-n").arg(target);
    if !args.is_empty() {
        open.arg("--args").args(args);
    }
    open.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    open
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::os::unix::fs::PermissionsExt as _;

    use emblem_domain::update::UpdateError;

    use super::*;
    use crate::staged::fixtures::{FEED_URL, Release, running};
    use crate::unpack::testzip::{Spec, bundle_specs, plist};

    /// A fake install: an old `Emblem.app` (build 1000) in a folder we can write, and the profile's
    /// `Updates` folder with a staged update of build 1001 when `staged` says so.
    struct Home {
        _root: tempfile::TempDir,
        apps: PathBuf,
        target: PathBuf,
        updates: PathBuf,
    }

    impl Home {
        fn new() -> Home {
            let root = tempfile::tempdir().unwrap();
            let apps = root.path().join("Applications");
            std::fs::create_dir(&apps).unwrap();
            let target = apps.join("Emblem.app");
            std::fs::create_dir_all(target.join("Contents/MacOS")).unwrap();
            std::fs::write(
                target.join("Contents/Info.plist"),
                plist("app.emblem.Emblem", "0.1.0", "0.1.0", "emblem"),
            )
            .unwrap();
            std::fs::write(target.join("Contents/MacOS/emblem"), b"OLD").unwrap();
            let updates = root.path().join("profile").join("Updates");
            std::fs::create_dir_all(updates.parent().unwrap()).unwrap();
            Home {
                _root: root,
                apps,
                target,
                updates,
            }
        }

        fn install<'a>(&'a self, release: &'a Release, running: &'a Running) -> Install<'a> {
            Install {
                target: &self.target,
                updates: &self.updates,
                trust: release.config.trust(),
                running,
            }
        }

        /// The names in the folder the app is in.
        fn apps_listing(&self) -> Vec<String> {
            let mut names: Vec<String> = std::fs::read_dir(&self.apps)
                .unwrap()
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            names
        }

        fn exe(&self) -> Vec<u8> {
            std::fs::read(self.target.join("Contents/MacOS/emblem")).unwrap()
        }

        fn previous_exe(&self) -> Option<Vec<u8>> {
            std::fs::read(self.apps.join("Emblem.app.previous/Contents/MacOS/emblem")).ok()
        }
    }

    const NEW_EXE: &[u8] = b"#!/bin/sh\nexit 0\n";

    #[test]
    fn a_real_swap_installs_the_new_bundle_and_keeps_the_old_one() {
        let home = Home::new();
        let release = Release::good();
        let staged = release.stage(&home.updates);
        let running = running();
        let got = apply_staged(&home.install(&release, &running), &Unsigned);
        assert_eq!(got, Applied::Installed { build: 1_001 });
        // The app's path now holds the new bundle (the executable bit kept), the old one is beside
        // it, and nothing else was left in the folder.
        assert_eq!(home.exe(), NEW_EXE);
        let mode = std::fs::metadata(home.target.join("Contents/MacOS/emblem"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o755);
        assert_eq!(home.previous_exe().as_deref(), Some(&b"OLD"[..]));
        assert_eq!(home.apps_listing(), ["Emblem.app", "Emblem.app.previous"]);
        // The staged folder is gone: the build is installed, not staged.
        assert!(!staged.exists());
        // A second launch finds nothing to do.
        let after = Running {
            build: 1_001,
            ..running
        };
        assert_eq!(
            apply_staged(&home.install(&release, &after), &Unsigned),
            Applied::Nothing
        );
    }

    #[test]
    fn the_previous_bundle_is_replaced_by_the_next_update_not_piled_up() {
        let home = Home::new();
        let release = Release::good();
        release.stage(&home.updates);
        assert_eq!(
            apply_staged(&home.install(&release, &running()), &Unsigned),
            Applied::Installed { build: 1_001 }
        );
        // The next release, build 1002 (the same archive shape under a newer build).
        let next_plist = plist("app.emblem.Emblem", "0.1.2", "0.1.2", "emblem");
        let mut specs = bundle_specs(&next_plist, "emblem");
        for s in &mut specs {
            if s.name.ends_with("MacOS/emblem") {
                s.data = b"#!/bin/sh\nexit 2\n".to_vec();
            }
        }
        let next = Release::of_build(&specs, 1_002, "0.1.2");
        next.stage(&home.updates);
        let now = Running {
            version: "0.1.1".to_owned(),
            build: 1_001,
            ..running()
        };
        assert_eq!(
            apply_staged(&home.install(&next, &now), &Unsigned),
            Applied::Installed { build: 1_002 }
        );
        assert_eq!(home.exe(), b"#!/bin/sh\nexit 2\n");
        // The one beside it is the app that was running (build 1001), not the first one.
        assert_eq!(home.previous_exe().as_deref(), Some(NEW_EXE));
        assert_eq!(home.apps_listing(), ["Emblem.app", "Emblem.app.previous"]);
    }

    /// The plan's `staged_update_reverified_before_swap`: one byte of the staged archive changes
    /// after staging; the swap refuses, the old bundle is untouched, the build is marked tried, and
    /// the app starts as it always did.
    #[test]
    fn staged_update_reverified_before_swap() {
        let home = Home::new();
        let release = Release::good();
        let staged = release.stage(&home.updates);
        let archive = staged.join(staged::ARCHIVE);
        let mut bytes = std::fs::read(&archive).unwrap();
        let at = bytes.len() / 2;
        bytes[at] ^= 1;
        std::fs::write(&archive, bytes).unwrap();
        let before = tree(&home.target);
        let got = apply_staged(&home.install(&release, &running()), &Unsigned);
        assert_eq!(
            got,
            Applied::Refused {
                build: 1_001,
                why: UpdateFailure::BadHash
            }
        );
        assert_eq!(
            tree(&home.target),
            before,
            "the old bundle must be untouched"
        );
        assert_eq!(home.exe(), b"OLD");
        assert_eq!(home.apps_listing(), ["Emblem.app"], "no folder left behind");
        assert!(
            staged.join(staged::TRIED).exists(),
            "marked so it is not retried"
        );
        // The next launch does not try again: it cleans up and starts.
        assert_eq!(
            apply_staged(&home.install(&release, &running()), &Unsigned),
            Applied::Nothing
        );
        assert!(!staged.exists());
        assert_eq!(home.exe(), b"OLD");
    }

    /// A listing of a tree with the bytes of every file, to show a tree is unchanged.
    fn tree(root: &Path) -> Vec<(String, Vec<u8>)> {
        fn walk(dir: &Path, root: &Path, out: &mut Vec<(String, Vec<u8>)>) {
            let mut kids: Vec<_> = std::fs::read_dir(dir)
                .unwrap()
                .map(|e| e.unwrap().path())
                .collect();
            kids.sort();
            for path in kids {
                let name = path.strip_prefix(root).unwrap().display().to_string();
                if path.is_dir() {
                    out.push((format!("{name}/"), Vec::new()));
                    walk(&path, root, out);
                } else {
                    out.push((name, std::fs::read(&path).unwrap()));
                }
            }
        }
        let mut out = Vec::new();
        walk(root, root, &mut out);
        out
    }

    /// Every step that can fail, one by one: the result is always "old bundle intact, build marked
    /// tried, nothing left behind, the app starts normally".
    #[test]
    fn every_fault_leaves_the_old_bundle_intact_and_the_build_marked() {
        struct Fault {
            fail: &'static str,
            swapped: Cell<bool>,
        }
        impl Ops for Fault {
            fn make_temp_dir(&self, parent: &Path, build: u32) -> io::Result<PathBuf> {
                RealOps.make_temp_dir(parent, build)
            }
            fn unpack(&self, archive: &Path, into: &Path) -> Result<PathBuf, ArchiveRefusal> {
                if self.fail == "disk full while unpacking" {
                    // Part of the tree is written, then the disk is full.
                    let _ = std::fs::create_dir(into);
                    let _ = std::fs::write(into.join("partial"), b"half");
                    return Err(ArchiveRefusal::Io);
                }
                RealOps.unpack(archive, into)
            }
            fn codesign(&self, _: &Path) -> bool {
                self.fail != "the code signature does not verify"
            }
            fn swap(&self, new: &Path, current: &Path) -> io::Result<()> {
                if self.fail == "the exchange fails" {
                    return Err(io::Error::other("rename failed"));
                }
                self.swapped.set(true);
                RealOps.swap(new, current)
            }
            fn keep_previous(&self, old: &Path, previous: &Path) -> io::Result<()> {
                RealOps.keep_previous(old, previous)
            }
        }
        let expected: [(&str, UpdateFailure); 3] = [
            ("disk full while unpacking", UpdateFailure::Disk),
            (
                "the code signature does not verify",
                UpdateFailure::Mismatch,
            ),
            ("the exchange fails", UpdateFailure::Disk),
        ];
        for (fail, why) in expected {
            let home = Home::new();
            let release = Release::good();
            let staged = release.stage(&home.updates);
            let before = tree(&home.target);
            let ops = Fault {
                fail,
                swapped: Cell::new(false),
            };
            let got = apply_staged(&home.install(&release, &running()), &ops);
            assert_eq!(got, Applied::Refused { build: 1_001, why }, "{fail}");
            assert_eq!(tree(&home.target), before, "{fail}");
            assert_eq!(
                home.apps_listing(),
                ["Emblem.app"],
                "{fail}: left a folder behind"
            );
            assert!(staged.join(staged::TRIED).exists(), "{fail}");
            assert!(
                !ops.swapped.get(),
                "{fail}: the exchange must not have been reached"
            );
            // Not retried at the next launch.
            assert_eq!(
                apply_staged(&home.install(&release, &running()), &Unsigned),
                Applied::Nothing,
                "{fail}"
            );
            assert_eq!(home.exe(), b"OLD", "{fail}");
        }
    }

    #[test]
    fn extraction_of_a_signed_but_hostile_archive_is_refused_and_nothing_escapes() {
        let home = Home::new();
        let plist_text = plist("app.emblem.Emblem", "0.1.1", "0.1.1", "emblem");
        let mut specs = bundle_specs(&plist_text, "emblem");
        specs.push(Spec::file("Emblem.app/../../../escape", b"x", 0o644));
        let release = Release::of(&specs);
        // Staging itself refuses this archive; to reach the swap with it, put the files in place as
        // if an older, laxer stager had (the swap must not trust the staging).
        let dir = home.updates.join("1001");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&home.updates, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::write(dir.join(staged::ARCHIVE), &release.zip).unwrap();
        std::fs::write(dir.join(staged::ARCHIVE_SIG), &release.zip_sig).unwrap();
        std::fs::write(dir.join(staged::FEED), &release.offer.signed.feed).unwrap();
        std::fs::write(dir.join(staged::FEED_SIG), &release.offer.signed.sig).unwrap();
        let before = tree(&home.target);
        let got = apply_staged(&home.install(&release, &running()), &Unsigned);
        assert_eq!(
            got,
            Applied::Refused {
                build: 1_001,
                why: UpdateFailure::Archive
            }
        );
        assert_eq!(tree(&home.target), before);
        assert_eq!(home.apps_listing(), ["Emblem.app"]);
        assert!(!home.apps.parent().unwrap().join("escape").exists());
        assert!(!home.apps.join("escape").exists());
    }

    /// Signed and hash-correct, and still not the update its feed entry describes (the wrong zip
    /// under a new feed): staging refuses it, and the swap checks again on its own.
    #[test]
    fn a_signed_archive_that_is_not_its_feed_entry_is_refused_at_the_swap() {
        for (what, plist_text) in [
            (
                "another build in the plist",
                plist("app.emblem.Emblem", "0.1.1", "0.1.5", "emblem"),
            ),
            (
                "another bundle id",
                plist("com.evil.App", "0.1.1", "0.1.1", "emblem"),
            ),
            (
                "another version name",
                plist("app.emblem.Emblem", "9.9", "0.1.1", "emblem"),
            ),
        ] {
            let home = Home::new();
            let release = Release::of(&bundle_specs(&plist_text, "emblem"));
            let dir = home.updates.join("1001");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::set_permissions(&home.updates, std::fs::Permissions::from_mode(0o700))
                .unwrap();
            std::fs::write(dir.join(staged::ARCHIVE), &release.zip).unwrap();
            std::fs::write(dir.join(staged::ARCHIVE_SIG), &release.zip_sig).unwrap();
            std::fs::write(dir.join(staged::FEED), &release.offer.signed.feed).unwrap();
            std::fs::write(dir.join(staged::FEED_SIG), &release.offer.signed.sig).unwrap();
            let before = tree(&home.target);
            let got = apply_staged(&home.install(&release, &running()), &Unsigned);
            assert_eq!(
                got,
                Applied::Refused {
                    build: 1_001,
                    why: UpdateFailure::Mismatch
                },
                "{what}"
            );
            assert_eq!(tree(&home.target), before, "{what}");
            assert_eq!(home.apps_listing(), ["Emblem.app"], "{what}");
            assert!(dir.join(staged::TRIED).exists(), "{what}");
        }
    }

    #[test]
    fn a_folder_that_cannot_be_written_means_nothing_is_done() {
        let home = Home::new();
        let release = Release::good();
        let staged = release.stage(&home.updates);
        std::fs::set_permissions(&home.apps, std::fs::Permissions::from_mode(0o555)).unwrap();
        let before = tree(&home.target);
        let got = apply_staged(&home.install(&release, &running()), &RealOps);
        std::fs::set_permissions(&home.apps, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(got, Applied::Nothing);
        assert_eq!(tree(&home.target), before);
        assert_eq!(home.apps_listing(), ["Emblem.app"]);
        // Nothing was verified or marked: the build is still staged, untried (the folder may be
        // made writable, or the app moved, and a later launch can use it).
        assert!(staged.exists());
        assert!(!staged.join(staged::TRIED).exists());
    }

    #[test]
    fn a_failed_keep_of_the_old_bundle_still_installs_and_keeps_the_old_one_somewhere() {
        struct NoKeep;
        impl Ops for NoKeep {
            fn make_temp_dir(&self, p: &Path, b: u32) -> io::Result<PathBuf> {
                RealOps.make_temp_dir(p, b)
            }
            fn unpack(&self, a: &Path, i: &Path) -> Result<PathBuf, ArchiveRefusal> {
                RealOps.unpack(a, i)
            }
            fn codesign(&self, _: &Path) -> bool {
                true
            }
            fn swap(&self, n: &Path, c: &Path) -> io::Result<()> {
                RealOps.swap(n, c)
            }
            fn keep_previous(&self, _: &Path, _: &Path) -> io::Result<()> {
                Err(io::Error::other("cannot keep"))
            }
        }
        let home = Home::new();
        let release = Release::good();
        release.stage(&home.updates);
        let got = apply_staged(&home.install(&release, &running()), &NoKeep);
        assert_eq!(got, Applied::Installed { build: 1_001 });
        assert_eq!(home.exe(), NEW_EXE);
        // The old bundle is not lost: it is in the private folder, which was not removed.
        let kept: Vec<String> = home
            .apps_listing()
            .into_iter()
            .filter(|n| n.starts_with(".emblem-update-"))
            .collect();
        assert_eq!(kept.len(), 1, "{:?}", home.apps_listing());
        let old = std::fs::read(
            home.apps
                .join(&kept[0])
                .join("new/Emblem.app/Contents/MacOS/emblem"),
        );
        assert_eq!(old.unwrap(), b"OLD");
    }

    #[test]
    fn what_is_not_newer_or_was_tried_or_is_stale_is_cleaned_and_nothing_swaps() {
        let home = Home::new();
        let release = Release::good();
        // The running app is already this build.
        release.stage(&home.updates);
        let caught_up = Running {
            build: 1_001,
            ..running()
        };
        assert_eq!(
            apply_staged(&home.install(&release, &caught_up), &Unsigned),
            Applied::Nothing
        );
        assert!(!home.updates.join("1001").exists());
        // An older staged build and a newer one: only the newest is looked at, the other removed.
        std::fs::create_dir_all(home.updates.join("900")).unwrap();
        std::fs::create_dir_all(home.updates.join("1001")).unwrap();
        std::fs::set_permissions(&home.updates, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(
            apply_staged(&home.install(&release, &running()), &Unsigned),
            // 1001 has none of the four files: it does not verify.
            Applied::Refused {
                build: 1_001,
                why: UpdateFailure::Disk
            }
        );
        assert!(!home.updates.join("900").exists());
        // The Updates folder is open to others: not used at all.
        std::fs::set_permissions(&home.updates, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::create_dir_all(home.updates.join("1002")).unwrap();
        assert_eq!(
            apply_staged(&home.install(&release, &running()), &Unsigned),
            Applied::Nothing
        );
        assert!(
            home.updates.join("1002").exists(),
            "left alone, not ours to clean"
        );
        // No Updates folder at all.
        let bare = Home::new();
        assert_eq!(
            apply_staged(&bare.install(&release, &running()), &Unsigned),
            Applied::Nothing
        );
    }

    #[test]
    fn a_staged_feed_for_another_key_or_host_is_refused_even_with_a_good_archive() {
        let home = Home::new();
        let release = Release::good();
        release.stage(&home.updates);
        // The app was rebuilt with another key: what was staged under the old one is not trusted.
        let other = emblem_domain::update::UpdateConfig::new(
            FEED_URL,
            emblem_testkit::TestSigner::generate().unwrap().public_key(),
            false,
        )
        .unwrap()
        .unwrap();
        let running = running();
        let install = Install {
            target: &home.target,
            updates: &home.updates,
            trust: other.trust(),
            running: &running,
        };
        assert_eq!(
            apply_staged(&install, &Unsigned),
            Applied::Refused {
                build: 1_001,
                why: UpdateError::BadSignature.into()
            }
        );
        assert_eq!(home.exe(), b"OLD");
    }

    #[test]
    fn swap_directories_exchanges_two_folders_atomically_or_not_at_all() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        std::fs::create_dir(&a).unwrap();
        std::fs::create_dir(&b).unwrap();
        std::fs::write(a.join("who"), b"a").unwrap();
        std::fs::write(b.join("who"), b"b").unwrap();
        swap_directories(&a, &b).unwrap();
        assert_eq!(std::fs::read(a.join("who")).unwrap(), b"b");
        assert_eq!(std::fs::read(b.join("who")).unwrap(), b"a");
        // One that is not there: an error, and the other is untouched.
        let err = swap_directories(&a, &dir.path().join("missing")).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
        assert_eq!(std::fs::read(a.join("who")).unwrap(), b"b");
        // A path with a NUL is refused before any call.
        let nul = Path::new(OsStr::from_bytes(b"a\0b"));
        assert!(swap_directories(&a, nul).is_err());
    }

    #[test]
    fn the_bundle_of_an_executable_is_found_only_in_the_bundle_layout() {
        for (exe, want) in [
            (
                "/Applications/Emblem.app/Contents/MacOS/emblem",
                Some("/Applications/Emblem.app"),
            ),
            (
                "/Users/me/My Apps/Emblem.app/Contents/MacOS/x",
                Some("/Users/me/My Apps/Emblem.app"),
            ),
            ("/Users/me/target/debug/emblem", None),
            ("/Applications/Emblem.app/Contents/Resources/emblem", None),
            ("/Applications/Emblem/Contents/MacOS/emblem", None),
            ("/emblem", None),
            ("emblem", None),
        ] {
            assert_eq!(
                bundle_path(Path::new(exe)),
                want.map(PathBuf::from),
                "{exe}"
            );
        }
    }

    #[test]
    fn relaunch_opens_the_bundle_with_the_old_arguments_and_nothing_else() {
        // Not run: only the command is built (the real relaunch is the app's, once, in a real
        // world). A new instance (`-n`) of the bundle, then the arguments the old one had.
        let target = Path::new("/Applications/Emblem.app");
        let words = |args: &[&str]| {
            let args: Vec<OsString> = args.iter().map(OsString::from).collect();
            let command = relaunch_command(target, &args);
            let mut all = vec![command.get_program().to_owned()];
            all.extend(command.get_args().map(OsStr::to_owned));
            all
        };
        assert_eq!(
            words(&[]),
            ["/usr/bin/open", "-n", "/Applications/Emblem.app"]
                .map(OsString::from)
                .to_vec()
        );
        assert_eq!(
            words(&["--world", "t1"]),
            [
                "/usr/bin/open",
                "-n",
                "/Applications/Emblem.app",
                "--args",
                "--world",
                "t1"
            ]
            .map(OsString::from)
            .to_vec()
        );
    }
}
