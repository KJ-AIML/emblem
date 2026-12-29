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
//! 0. every private folder an earlier attempt left beside the app is swept (see below), before
//!    anything looks at what is staged, so a launch that goes no further still does it. (The app
//!    reaches this step only when a build folder is staged; a launch with none, the usual state
//!    after such an attempt, sweeps through `sweep_leftovers_beside` itself, under the same lock.)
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
//!    staging), the download quarantine mark is taken off every file and folder of that tree
//!    (`quarantine`), its plist is checked against the feed entry, and its code signature verified;
//! 6. the new bundle and the app are **exchanged in one atomic step** (`renamex_np` with
//!    `RENAME_SWAP`): there is never a moment with no working bundle at the app's path; the call
//!    either swaps or does nothing;
//! 7. the old bundle, now in the private folder, is kept as `<name>.previous` beside the app (the
//!    one from the update before it is removed), so a bad update can be undone by hand; if that
//!    cannot be done the old bundle stays in the private folder, which is then not removed (and is
//!    swept, with any other private folder an attempt left behind, at the next launch: step 0).
//!
//! The old bundle is kept beside the app and not under `Updates/` because that is the one place that
//! is on the app's volume for certain, so the last step is a rename that cannot half-succeed; the
//! name has no `.app` ending, so Launch Services does not see a second Emblem.

#![allow(unsafe_code)]

use std::ffi::{CString, OsStr, OsString};
use std::io;
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _};
use std::os::unix::process::CommandExt as _;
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

/// Is there a staged build under `updates` (a folder of ours with a build's folder in it)? A cheap
/// look at the folder's listing, with no lock: the launch asks it first so that a launch with nothing
/// staged (nearly every launch) touches nothing else.
pub fn has_staged(updates: &Path) -> bool {
    staged_builds(updates).is_some_and(|builds| !builds.is_empty())
}

/// Is `name` exactly what `RealOps::make_temp_dir` names its folder: `.emblem-update-` and three
/// numbers (the build, the process id, the time) joined by `-`? Nothing that merely starts the same
/// way is ours.
fn is_private_folder_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix(".emblem-update-") else {
        return false;
    };
    let mut parts = rest.split('-');
    let numbers = [parts.next(), parts.next(), parts.next()];
    parts.next().is_none()
        && numbers
            .iter()
            .all(|n| n.is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())))
}

/// The private folders (`.emblem-update-<build>-<pid>-<time>`, see `is_private_folder_name`) in
/// `parent` that an earlier attempt left: only real folders (a link is left alone, never followed)
/// owned by this user. One rule for `has_leftovers_beside` (asked without the lock) and
/// `sweep_leftovers` (done under it).
fn leftovers(parent: &Path) -> Vec<PathBuf> {
    let Ok(children) = std::fs::read_dir(parent) else {
        return Vec::new();
    };
    children
        .flatten()
        .filter(|child| {
            child
                .file_name()
                .to_str()
                .is_some_and(is_private_folder_name)
        })
        .map(|child| child.path())
        .filter(|path| {
            std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir() && m.uid() == euid())
        })
        .collect()
}

/// Removes the private folders an earlier attempt left in `parent` (`leftovers`). Only called by the
/// one process that holds the profile's lock.
///
/// A leftover from an attempt that could not keep the old bundle (`keep_previous` failed) holds the
/// only copy of the bundle before the installed one, and it is swept at the next launch that holds
/// the lock, whatever that launch does: at the top of `apply` when a build is staged, and by the
/// launch itself (`sweep_leftovers_beside`) when none is, which is the usual state after such an
/// attempt (only the `<build>.tried` mark is left). The runbook says so.
fn sweep_leftovers(parent: &Path) {
    for path in leftovers(parent) {
        let _gone = std::fs::remove_dir_all(&path);
    }
}

/// Is there a private folder of an earlier attempt beside the app `target`? A listing of the app's
/// folder and nothing else, with no lock: the launch asks it so that a launch with nothing to sweep
/// (nearly every launch) takes no lock for it.
pub fn has_leftovers_beside(target: &Path) -> bool {
    target
        .parent()
        .is_some_and(|parent| !leftovers(parent).is_empty())
}

/// Sweeps the private folders of earlier attempts beside the app `target`. **Under the profile's
/// lock only** (the caller holds it): no other Emblem is swapping, so none of them is in progress.
pub fn sweep_leftovers_beside(target: &Path) {
    if let Some(parent) = target.parent() {
        sweep_leftovers(parent);
    }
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
    // The caller holds the profile's lock, so no other Emblem is swapping: any private folder an
    // earlier attempt left beside the app (killed mid-unpack, or one that could not keep the old
    // bundle) is stale. Swept on every launch, before anything else decides to return: a launch
    // that finds nothing newer, or a build already tried, would otherwise leave it until the next
    // release.
    sweep_leftovers_beside(install.target);
    let Some(builds) = staged_builds(install.updates) else {
        return Applied::Nothing;
    };
    let Some(((build, dir), older)) = builds.split_first().map(|(a, b)| (a.clone(), b)) else {
        return Applied::Nothing;
    };
    for (_, stale) in older {
        remove_staged(stale);
    }
    // Tombstones of builds that are installed or older can never be offered again.
    staged::forget_tombstones_up_to(install.updates, install.running.build);
    // Nothing newer than what runs: clean up, start as always.
    if build <= install.running.build {
        remove_staged(&dir);
        return Applied::Nothing;
    }
    // A build already tried: the payload goes, the tombstone stays (it outlives the folder, so
    // `auto_update` does not fetch the same build again at the next chance).
    if dir.join(staged::TRIED).exists() {
        let _kept = staged::write_tombstone(install.updates, build);
        remove_staged(&dir);
        return Applied::Nothing;
    }
    // A download that Emblem was quit in the middle of: it was never staged, so it did not fail either.
    // Marked as tried it would not be fetched by itself again.
    if !staged::is_finished(&dir) {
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
            // Installed: the build can never be offered again, so its mark is not needed.
            staged::forget_tombstones_up_to(install.updates, build);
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
    // No quarantine mark stays on a tree we unpacked from bytes we verified (`quarantine`): done
    // here whatever `ops.unpack` did, so a mark the system added cannot reach the installed app.
    if crate::quarantine::clear_tree(&app).is_err() {
        return Step::Refused(UpdateFailure::Disk);
    }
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

/// Can the folder `dir` take a new folder: a real folder this user may write to (`access(2)` with
/// `W_OK`, which is also no for a read-only volume)? An update is swapped in by making a private
/// folder beside the app, so this decides whether an update can ever apply.
pub fn folder_is_writable(dir: &Path) -> bool {
    let Ok(path) = CString::new(dir.as_os_str().as_bytes()) else {
        return false;
    };
    if !std::fs::metadata(dir).is_ok_and(|m| m.is_dir()) {
        return false;
    }
    // SAFETY: `path` is a NUL-terminated C string that lives until after the call, which only reads
    // it; `W_OK` is a documented mode.
    unsafe { libc::access(path.as_ptr(), libc::W_OK) == 0 }
}

/// Can an update replace the bundle `bundle`? The swap exchanges the bundle with the new tree and
/// then moves it beside the app, and **moving a folder needs write permission on the folder itself**
/// as well as on the folder it is in. So all of these must hold:
/// - the folder the bundle is in takes a new folder (`folder_is_writable`);
/// - the bundle itself is writable by this user (`folder_is_writable` again: a bundle put in
///   `/Applications` by another administrator, or by root, is 0755 and theirs: the exchange fails
///   with `EACCES`, so the person would be offered an update that can never apply);
/// - when the folder has the sticky bit, this user owns the bundle or the folder (`sticky_allows`).
pub fn can_replace(bundle: &Path) -> bool {
    can_replace_as(bundle, euid())
}

/// `can_replace` with the sticky rule asked for `user` (the write checks are this process's own).
fn can_replace_as(bundle: &Path, user: u32) -> bool {
    let Some(parent) = bundle.parent() else {
        return false;
    };
    if !folder_is_writable(parent) || !folder_is_writable(bundle) {
        return false;
    }
    // The folder is read through a link, as its writability is (`access` follows links); the
    // bundle's own entry is what moves, so it is not followed.
    match (std::fs::metadata(parent), std::fs::symlink_metadata(bundle)) {
        (Ok(folder), Ok(entry)) => sticky_allows(folder.mode(), folder.uid(), entry.uid(), user),
        _ => false,
    }
}

/// The sticky-bit rule, as a pure function so a table can test it (a test cannot make a file that
/// belongs to someone else): in a folder with the sticky bit only the owner of an entry, the owner of
/// the folder, or root may move the entry.
fn sticky_allows(folder_mode: u32, folder_owner: u32, bundle_owner: u32, user: u32) -> bool {
    folder_mode & 0o1000 == 0 || user == 0 || user == folder_owner || user == bundle_owner
}

/// Opens the new app **once this process has gone** (`after_exit_command`), with the arguments the
/// old one was started with (`--world`, flags). The caller exits right after, **having released the
/// profile's lock first** (a new process that finds it held would only bring the exiting one to the
/// front and start nothing: `updater::launch_update` orders it).
///
/// Why it waits: the Dock gives an app that is opened while another copy of it still runs an icon of
/// its own. With Emblem pinned, the pinned icon belonged to the old process, so after an update there
/// were two: the pinned one, not running, and the new app's (#208).
///
/// If the waiting command cannot be started, the new app is opened at once instead (`relaunch_via`):
/// two icons are better than no Emblem. Known limit of either way: a launch that came from opening a
/// URL or a file (an Apple Event) does not carry it across the relaunch; the new app starts as if
/// opened by hand.
pub fn relaunch(target: &Path, args: &[OsString]) -> io::Result<()> {
    relaunch_with(target, args, &|c| c.spawn().map(drop), &run_bounded)
}

/// Opens `target` with `args` once this process has gone, for an Emblem that is running and about to
/// quit. As `relaunch`, but an error when the waiting command cannot be started: opened at once, the new
/// process would find the profile in use, bring this one to the front and end, and after the quit
/// there would be none.
pub fn reopen_after_exit(target: &Path, args: &[OsString]) -> io::Result<()> {
    reopen_with(target, args, &|c| c.spawn().map(drop))
}

/// `reopen_after_exit` with the way the waiting command is started (`relaunch_with`'s `start`).
fn reopen_with(
    target: &Path,
    args: &[OsString],
    start: &dyn Fn(&mut std::process::Command) -> io::Result<()>,
) -> io::Result<()> {
    let exe = executable_of(target)?;
    start(&mut after_exit_command(
        std::process::id(),
        Path::new(OPEN),
        target,
        &exe,
        args,
    ))
}

/// `relaunch` with the way the waiting command is started (`start`: it must not wait for it, the
/// command waits for this process) and the way the others are run (`run`, see `relaunch_via`).
fn relaunch_with(
    target: &Path,
    args: &[OsString],
    start: &dyn Fn(&mut std::process::Command) -> io::Result<()>,
    run: &dyn Fn(&mut std::process::Command) -> io::Result<bool>,
) -> io::Result<()> {
    match reopen_with(target, args, start) {
        Ok(()) => Ok(()),
        Err(_) => relaunch_via(target, args, run),
    }
}

/// The system's `open`.
const OPEN: &str = "/usr/bin/open";

/// Waits until the process `$1` has gone, at most about ten seconds, then opens the app `$3` with
/// `$2` (`open`) and the arguments after `$4`; if that fails it becomes the app's own executable
/// `$4` with the same arguments. The second in between is for the Dock, which hears of the end a
/// little later: with no pause, on a busy Mac, it still gave a second icon in 5 of 7 tries; with half
/// a second in none of 7. A fixed text: every path and argument is a word of its own
/// (`"$1"`, `"$@"`), never part of the script, so nothing in them is read as a command.
const AFTER_EXIT: &str = r#"pid=$1 open=$2 app=$3 exe=$4; shift 4
n=0; while [ "$n" -lt 200 ] && kill -0 "$pid" 2>/dev/null; do /bin/sleep 0.05; n=$((n+1)); done
/bin/sleep 1
if [ "$#" -gt 0 ]; then "$open" -n "$app" --args "$@"; else "$open" -n "$app"; fi || exec "$exe" "$@""#;

/// The command that opens `target` with `args` once the process `pid` has gone (`AFTER_EXIT`), in a
/// process group of its own, so that it outlives the app that starts it. No input and no output.
fn after_exit_command(
    pid: u32,
    open: &Path,
    target: &Path,
    exe: &Path,
    args: &[OsString],
) -> std::process::Command {
    let mut wait = std::process::Command::new("/bin/sh");
    wait.arg("-c")
        .arg(AFTER_EXIT)
        .arg("emblem-reopen")
        .arg(pid.to_string())
        .args([open, target, exe])
        .args(args)
        .process_group(0)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    wait
}

/// Opens the new app at once, while this process still runs: `open -n`, and if that cannot be started
/// or exits with a failure within a few seconds, the new app's own executable
/// (`<target>/Contents/MacOS/<CFBundleExecutable>`, an absolute path, the same arguments, no shell), so
/// the person is never left with the old process gone and nothing started. `run` returns `Ok(true)` when the command is
/// launched (running after a short wait, or exited with success).
pub fn relaunch_via(
    target: &Path,
    args: &[OsString],
    run: &dyn Fn(&mut std::process::Command) -> io::Result<bool>,
) -> io::Result<()> {
    if run(&mut relaunch_command(target, args)).unwrap_or(false) {
        return Ok(());
    }
    let exe = executable_of(target)?;
    if run(&mut direct_command(&exe, args))? {
        Ok(())
    } else {
        Err(io::Error::other("the new Emblem did not start"))
    }
}

/// How long a started command is watched before it is taken to be running.
const WATCH: std::time::Duration = std::time::Duration::from_secs(3);

/// Starts `command` and watches it for `WATCH`: `Ok(false)` if it exits with a failure in that
/// time, `Ok(true)` if it exits with success or is still running (an app that started).
fn run_bounded(command: &mut std::process::Command) -> io::Result<bool> {
    let mut child = command.spawn()?;
    let deadline = std::time::Instant::now() + WATCH;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status.success());
        }
        if std::time::Instant::now() >= deadline {
            return Ok(true);
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// The path of the bundle's executable, from its `Info.plist` (`CFBundleExecutable`: one file
/// name, no `/`).
fn executable_of(target: &Path) -> io::Result<PathBuf> {
    let plist = target.join("Contents").join("Info.plist");
    let bytes = std::fs::read(&plist)?;
    let info = emblem_domain::update::read_info(&bytes)
        .ok_or_else(|| io::Error::other("the new app's Info.plist cannot be read"))?;
    let name = info.executable;
    if name.is_empty() || name.contains(['/', '\0']) || name.starts_with('.') {
        return Err(io::Error::other("the new app names no usable executable"));
    }
    Ok(target.join("Contents").join("MacOS").join(name))
}

/// The command that starts the executable `exe` itself with `args`: no shell, no input, no output.
pub fn direct_command(exe: &Path, args: &[OsString]) -> std::process::Command {
    let mut direct = std::process::Command::new(exe);
    direct
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    direct
}

/// The command `relaunch_via` runs first: `/usr/bin/open -n <target> [--args <args>...]`, with no input and
/// no output.
pub fn relaunch_command(target: &Path, args: &[OsString]) -> std::process::Command {
    let mut open = std::process::Command::new(OPEN);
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

    /// Emblem was quit while it downloaded: the build's folder has a part of the archive and nothing
    /// that says it was verified. It never was an update that failed, so it is not marked as tried:
    /// marked, `auto_update` would not fetch the build again and the person would have to know to press
    /// Install. The part goes, and the next check starts over.
    #[test]
    fn a_download_cut_short_by_a_quit_is_not_an_update_that_failed() {
        let home = Home::new();
        let release = Release::good();
        let staging =
            staged::Staging::create(&home.updates, 1_001, staged::Replace::Never).unwrap();
        std::fs::write(staging.archive_path(), b"PK, and not much more").unwrap();
        assert_eq!(
            apply_staged(&home.install(&release, &running()), &Unsigned),
            Applied::Nothing
        );
        assert!(
            !home.updates.join("1001").exists(),
            "the part is still there"
        );
        assert_eq!(home.exe(), b"OLD");
        assert_eq!(home.apps_listing(), ["Emblem.app"]);
        // `auto_update` may fetch it again, and that one installs.
        staged::Staging::create(&home.updates, 1_001, staged::Replace::Never)
            .unwrap()
            .discard();
        release.stage(&home.updates);
        assert_eq!(
            apply_staged(&home.install(&release, &running()), &Unsigned),
            Applied::Installed { build: 1_001 }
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

    /// A build that always fails at the swap is never fetched again by `auto_update`: not in the
    /// session that tried it, not after the next launch has cleaned the payload, not after a dozen
    /// launches (the reviewer's `r_tombstone_lasts_one_launch_only`, expecting no retry). A newer
    /// build, or the person's own Install click, starts over.
    #[test]
    fn a_tried_build_stays_tombstoned_across_launches_until_something_newer_or_a_click() {
        struct BadSig;
        impl Ops for BadSig {
            fn make_temp_dir(&self, parent: &Path, build: u32) -> io::Result<PathBuf> {
                RealOps.make_temp_dir(parent, build)
            }
            fn unpack(&self, a: &Path, i: &Path) -> Result<PathBuf, ArchiveRefusal> {
                RealOps.unpack(a, i)
            }
            fn codesign(&self, _: &Path) -> bool {
                false
            }
            fn swap(&self, n: &Path, c: &Path) -> io::Result<()> {
                RealOps.swap(n, c)
            }
            fn keep_previous(&self, o: &Path, p: &Path) -> io::Result<()> {
                RealOps.keep_previous(o, p)
            }
        }
        let home = Home::new();
        let release = Release::good();
        let run = running();
        let install = home.install(&release, &run);
        for cycle in 1..=3 {
            // The session fetches the build (the first cycle by a click, the later ones as a stage
            // that was allowed before this fix would have been): it is staged, then launched into.
            release.stage(&home.updates);
            assert_eq!(
                apply_staged(&install, &BadSig),
                Applied::Refused {
                    build: 1_001,
                    why: UpdateFailure::Mismatch
                },
                "cycle {cycle}: launch A"
            );
            assert!(
                matches!(
                    staged::Staging::create(&home.updates, 1_001, staged::Replace::Never),
                    Err(staged::StageError::Tombstoned)
                ),
                "cycle {cycle}: auto stage during the session"
            );
            // The next launch cleans the payload ...
            assert_eq!(
                apply_staged(&install, &BadSig),
                Applied::Nothing,
                "cycle {cycle}: launch B"
            );
            assert!(
                !home.updates.join("1001").exists(),
                "cycle {cycle}: payload cleaned"
            );
            // ... and the build is still not fetched again.
            assert!(
                matches!(
                    staged::Staging::create(&home.updates, 1_001, staged::Replace::Never),
                    Err(staged::StageError::Tombstoned)
                ),
                "cycle {cycle}: auto stage after launch B"
            );
            // The person's click starts over (and, for the next cycle, so does the stage).
            let by_click =
                staged::Staging::create(&home.updates, 1_001, staged::Replace::Always).unwrap();
            by_click.discard();
            assert!(
                !staged::tombstone_path(&home.updates, 1_001).exists(),
                "cycle {cycle}: a click clears the tombstone"
            );
        }
        // A newer build is offered: the old tombstone is obsolete and goes.
        release.stage(&home.updates);
        assert_eq!(
            apply_staged(&install, &BadSig),
            Applied::Refused {
                build: 1_001,
                why: UpdateFailure::Mismatch
            }
        );
        let newer = staged::Staging::create(&home.updates, 1_002, staged::Replace::Never).unwrap();
        newer.discard();
        assert!(!staged::tombstone_path(&home.updates, 1_001).exists());
        // And the tombstone of an installed build is not left behind.
        let ok_home = Home::new();
        let ok = Release::good();
        ok.stage(&ok_home.updates);
        staged::write_tombstone(&ok_home.updates, 1_001).unwrap();
        let ok_install = ok_home.install(&ok, &run);
        assert_eq!(
            apply_staged(&ok_install, &Unsigned),
            Applied::Installed { build: 1_001 }
        );
        assert!(!staged::tombstone_path(&ok_home.updates, 1_001).exists());
    }

    /// The tree the swap installs is never quarantined: whatever marks the system put on the files
    /// Emblem unpacked (here: set on every file and folder right after the unpack), the installed
    /// tree has none, so Gatekeeper has nothing to block the next launch with.
    #[test]
    fn the_installed_tree_carries_no_quarantine_mark() {
        use crate::quarantine::{all_paths, has_quarantine, set_quarantine};
        struct Marking;
        impl Ops for Marking {
            fn make_temp_dir(&self, p: &Path, b: u32) -> io::Result<PathBuf> {
                RealOps.make_temp_dir(p, b)
            }
            fn unpack(&self, a: &Path, i: &Path) -> Result<PathBuf, ArchiveRefusal> {
                let app = RealOps.unpack(a, i)?;
                for path in all_paths(&app) {
                    set_quarantine(&path).map_err(|_| ArchiveRefusal::Io)?;
                }
                Ok(app)
            }
            fn codesign(&self, _: &Path) -> bool {
                true
            }
            fn swap(&self, n: &Path, c: &Path) -> io::Result<()> {
                RealOps.swap(n, c)
            }
            fn keep_previous(&self, o: &Path, p: &Path) -> io::Result<()> {
                RealOps.keep_previous(o, p)
            }
        }
        let home = Home::new();
        let release = Release::good();
        release.stage(&home.updates);
        let got = apply_staged(&home.install(&release, &running()), &Marking);
        assert_eq!(got, Applied::Installed { build: 1_001 });
        for path in all_paths(&home.target) {
            assert!(!has_quarantine(&path), "{path:?} is quarantined");
        }
        assert_eq!(home.exe(), NEW_EXE);
    }

    /// A private folder left in the app's folder by an earlier attempt that was killed, or that could
    /// not keep the old bundle, is swept at the next launch (this process holds the profile's lock,
    /// so none is in progress): only folders named like ours, that are real folders, owned by us.
    #[test]
    fn leftover_private_folders_are_swept_at_the_next_attempt() {
        let home = Home::new();
        let release = Release::good();
        release.stage(&home.updates);
        let old_a = home.apps.join(".emblem-update-1001-4242-1");
        std::fs::create_dir_all(old_a.join("new/Emblem.app/Contents")).unwrap();
        std::fs::write(old_a.join("new/Emblem.app/Contents/partial"), b"half").unwrap();
        let keep_other = home.apps.join(".emblem-other");
        std::fs::create_dir(&keep_other).unwrap();
        // The reviewer's N3: only the exact shape `make_temp_dir` makes is ours. Folders that merely
        // start the same way (a person's own, a tool's) are left alone.
        let look_alikes: Vec<PathBuf> = [
            ".emblem-update-notes",
            ".emblem-update-1001",
            ".emblem-update-1001-4242",
            ".emblem-update-1001-4242-1-9",
            ".emblem-update-1001-x-1",
            ".emblem-update-1001--1",
            ".emblem-update--4242-1",
            ".emblem-update-",
            ".emblem-update-1001-4242-1.bak",
            ".emblem-updates-1001-4242-1",
        ]
        .iter()
        .map(|name| {
            let dir = home.apps.join(name);
            std::fs::create_dir(&dir).unwrap();
            std::fs::write(dir.join("mine"), b"mine").unwrap();
            dir
        })
        .collect();
        // Task 15 M1: the file and the link are named exactly like ours, so it is the link/file
        // guard (a real folder, not followed) that keeps them, not the name.
        let keep_file = home.apps.join(".emblem-update-1001-4242-2");
        std::fs::write(&keep_file, b"a file is not a folder of ours").unwrap();
        let victim = home.apps.join("victim");
        std::fs::create_dir(&victim).unwrap();
        std::fs::write(victim.join("keep"), b"keep").unwrap();
        let link = home.apps.join(".emblem-update-1001-4242-3");
        std::os::unix::fs::symlink(&victim, &link).unwrap();
        let got = apply_staged(&home.install(&release, &running()), &Unsigned);
        assert_eq!(got, Applied::Installed { build: 1_001 });
        assert!(!old_a.exists(), "the leftover was not swept");
        assert!(
            keep_other.exists(),
            "a folder not named like ours was removed"
        );
        // What the swap itself names its folder is recognised as ours (the two cannot drift apart).
        let made = RealOps.make_temp_dir(&home.apps, 1_001).unwrap();
        let made_name = made.file_name().unwrap().to_str().unwrap().to_owned();
        assert!(is_private_folder_name(&made_name), "{made_name}");
        std::fs::remove_dir(&made).unwrap();
        for dir in &look_alikes {
            assert!(
                dir.join("mine").exists(),
                "{dir:?}: a folder that only looks like ours was removed"
            );
        }
        assert!(keep_file.exists(), "a file was removed");
        assert!(is_private_folder_name(".emblem-update-1001-4242-2"));
        assert!(is_private_folder_name(".emblem-update-1001-4242-3"));
        assert!(
            std::fs::symlink_metadata(&link).is_ok(),
            "a link was removed (or followed)"
        );
        assert!(victim.join("keep").exists(), "a link was followed");
    }

    /// NET-7: `apply` sweeps the leftovers too when it finds nothing to apply, not only when it goes
    /// on to a new attempt. This is the unit: cases 1 and 2 (no `Updates` folder, an empty one) are
    /// states in which the app never calls `apply_staged` (`has_staged` is false); the app sweeps
    /// there through `sweep_leftovers_beside`, tested in `update_flow_tests` on `launch_update`.
    #[test]
    fn leftover_private_folders_are_swept_on_a_launch_that_applies_nothing() {
        // A leftover with a partial bundle in it, and a folder that is not ours (the name's shape).
        fn leave(home: &Home) -> (PathBuf, PathBuf) {
            let ours = home.apps.join(".emblem-update-1001-4242-1");
            std::fs::create_dir_all(ours.join("new/Emblem.app/Contents")).unwrap();
            std::fs::write(ours.join("new/Emblem.app/Contents/partial"), b"half").unwrap();
            let not_ours = home.apps.join(".emblem-update-1001-4242-1.bak");
            std::fs::create_dir(&not_ours).unwrap();
            std::fs::write(not_ours.join("mine"), b"mine").unwrap();
            (ours, not_ours)
        }
        let check = |home: &Home, left: &(PathBuf, PathBuf), what: &str| {
            assert!(!left.0.exists(), "{what}: the leftover was not swept");
            assert!(
                left.1.join("mine").exists(),
                "{what}: a folder not named like ours was removed"
            );
            assert_eq!(home.exe(), b"OLD", "{what}: the app was touched");
        };

        // 1. Nothing staged at all (no `Updates` folder yet).
        let home = Home::new();
        let release = Release::good();
        let left = leave(&home);
        assert!(!home.updates.exists());
        assert_eq!(
            apply_staged(&home.install(&release, &running()), &Unsigned),
            Applied::Nothing
        );
        check(&home, &left, "nothing staged, no folder");

        // 2. An `Updates` folder with nothing in it.
        let home = Home::new();
        let left = leave(&home);
        std::fs::create_dir_all(&home.updates).unwrap();
        assert_eq!(
            apply_staged(&home.install(&release, &running()), &Unsigned),
            Applied::Nothing
        );
        check(&home, &left, "nothing staged, empty folder");

        // 3. A staged build that is not newer than the one that runs.
        let home = Home::new();
        let left = leave(&home);
        release.stage(&home.updates);
        let current = Running {
            build: 1_001,
            ..running()
        };
        assert_eq!(
            apply_staged(&home.install(&release, &current), &Unsigned),
            Applied::Nothing
        );
        check(&home, &left, "staged build not newer");

        // 4. A staged build that was already tried.
        let home = Home::new();
        let left = leave(&home);
        let staged = release.stage(&home.updates);
        staged::mark_tried(&staged).unwrap();
        assert_eq!(
            apply_staged(&home.install(&release, &running()), &Unsigned),
            Applied::Nothing
        );
        check(&home, &left, "staged build already tried");
        assert!(!staged.exists(), "the tried payload stays staged");
    }

    /// R-1: what the launch asks without the lock (`has_leftovers_beside`) and what it does under
    /// it (`sweep_leftovers_beside`) are one rule: only an exact-shaped real folder of ours counts.
    #[test]
    fn leftovers_beside_the_app_are_found_and_swept_by_one_rule() {
        let home = Home::new();
        assert!(!has_leftovers_beside(&home.target));
        // None of these is ours: look-alikes, a file and a link named exactly like ours.
        for name in [
            ".emblem-update-notes",
            ".emblem-update-1001-4242",
            "Emblem.app.previous",
        ] {
            std::fs::create_dir(home.apps.join(name)).unwrap();
        }
        std::fs::write(home.apps.join(".emblem-update-1001-4242-2"), b"file").unwrap();
        std::os::unix::fs::symlink(&home.apps, home.apps.join(".emblem-update-1001-4242-3"))
            .unwrap();
        assert!(!has_leftovers_beside(&home.target));
        sweep_leftovers_beside(&home.target);
        assert_eq!(home.apps_listing().len(), 6, "{:?}", home.apps_listing());
        // One that is.
        let ours = home.apps.join(".emblem-update-1001-4242-1");
        std::fs::create_dir_all(ours.join("new")).unwrap();
        assert!(has_leftovers_beside(&home.target));
        sweep_leftovers_beside(&home.target);
        assert!(!ours.exists());
        assert!(!has_leftovers_beside(&home.target));
        assert_eq!(home.apps_listing().len(), 6);
        // A target with no folder to look in finds nothing and does nothing.
        assert!(!has_leftovers_beside(Path::new("/")));
        sweep_leftovers_beside(Path::new("/"));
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
        std::fs::write(home.updates.join("1001").join(staged::ARCHIVE_SIG), b"").unwrap();
        assert_eq!(
            apply_staged(&home.install(&release, &running()), &Unsigned),
            // 1001 was staged to the end (its last file is there) and does not verify.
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

    /// Can an update ever be swapped in where the app is? The folder it is in must take a new folder
    /// (`access(2)` with `W_OK`: it also says no for a read-only volume, and so for the read-only
    /// mount a quarantined, translocated copy runs from).
    #[test]
    fn an_app_can_update_itself_only_where_its_folder_is_writable() {
        let dir = tempfile::tempdir().unwrap();
        let apps = dir.path().join("Applications");
        std::fs::create_dir(&apps).unwrap();
        let bundle = apps.join("Emblem.app");
        std::fs::create_dir(&bundle).unwrap();
        assert!(can_replace(&bundle));
        std::fs::set_permissions(&apps, std::fs::Permissions::from_mode(0o555)).unwrap();
        let locked = can_replace(&bundle);
        std::fs::set_permissions(&apps, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(
            !locked,
            "a folder with no write permission is not one an update can use"
        );
        // Not a folder, a missing folder and a path with a NUL are no.
        assert!(!folder_is_writable(&dir.path().join("missing")));
        let file = dir.path().join("file");
        std::fs::write(&file, b"x").unwrap();
        assert!(!folder_is_writable(&file));
        assert!(!folder_is_writable(Path::new(OsStr::from_bytes(b"a\0b"))));
        // A bundle with no parent (the root) cannot be replaced.
        assert!(!can_replace(Path::new("/")));
    }

    /// The reviewer's N1: the swap moves the bundle itself (into the private folder), and moving a
    /// folder needs write permission on that folder too, so a bundle this user cannot write (put there
    /// by another administrator, or by root) cannot be swapped even when its parent can take a new
    /// folder. `can_replace` must say what the real exchange will do.
    #[test]
    fn a_bundle_the_user_cannot_write_cannot_be_replaced_even_in_a_writable_folder() {
        let dir = tempfile::tempdir().unwrap();
        let apps = dir.path().join("Applications");
        std::fs::create_dir(&apps).unwrap();
        let bundle = apps.join("Emblem.app");
        std::fs::create_dir(&bundle).unwrap();
        // A tree to swap in, made the way the swap makes it (ours, writable).
        let fresh = dir.path().join("fresh");
        std::fs::create_dir(&fresh).unwrap();
        assert!(can_replace(&bundle));
        std::fs::set_permissions(&bundle, std::fs::Permissions::from_mode(0o555)).unwrap();
        let decided = can_replace(&bundle);
        let swapped = swap_directories(&fresh, &bundle);
        std::fs::set_permissions(&bundle, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(
            !decided,
            "a bundle with no write permission cannot be moved by the swap"
        );
        // The decision agrees with the operation it predicts (as the reviewer reproduced on a 0555
        // folder: `EACCES`).
        assert_eq!(decided, swapped.is_ok(), "{swapped:?}");
    }

    /// In a folder with the sticky bit only the owner of an entry, or of the folder, can move it.
    /// A real sticky folder of ours with our own bundle is fine; the rule itself is a table, because a
    /// test cannot make a file that belongs to someone else.
    #[test]
    fn a_sticky_folder_lets_only_the_owner_of_the_bundle_or_of_the_folder_move_it() {
        let dir = tempfile::tempdir().unwrap();
        let apps = dir.path().join("Applications");
        std::fs::create_dir(&apps).unwrap();
        let bundle = apps.join("Emblem.app");
        std::fs::create_dir(&bundle).unwrap();
        std::fs::set_permissions(&apps, std::fs::Permissions::from_mode(0o1777)).unwrap();
        assert!(can_replace(&bundle), "our own bundle in a sticky folder");
        std::fs::set_permissions(&apps, std::fs::Permissions::from_mode(0o755)).unwrap();
        // (folder mode, folder owner, bundle owner, who we are) -> may the bundle be moved?
        let rows: [(u32, u32, u32, u32, bool); 7] = [
            (0o755, 0, 0, 501, true),    // not sticky: only the write permission decides
            (0o1777, 0, 0, 501, false),  // sticky, both owned by root, we are not
            (0o1777, 0, 501, 501, true), // sticky, the bundle is ours
            (0o1777, 501, 0, 501, true), // sticky, the folder is ours
            (0o1777, 0, 502, 501, false), // sticky, the bundle is another user's
            (0o1777, 0, 0, 0, true),     // root can
            (0o2775, 0, 0, 501, true),   // setgid is not the sticky bit
        ];
        for (mode, folder_owner, bundle_owner, user, want) in rows {
            assert_eq!(
                sticky_allows(mode, folder_owner, bundle_owner, user),
                want,
                "{mode:o} folder {folder_owner} bundle {bundle_owner} user {user}"
            );
        }
    }

    /// Task 15 M2 and M4: `can_replace` asks `sticky_allows` with the folder's own mode and owners,
    /// read through a link (writability follows links, so the sticky bit must too). Who "we" are is
    /// passed in, so another user can be asked about without a file of theirs.
    #[test]
    fn the_sticky_rule_decides_can_replace_and_follows_a_linked_folder() {
        let dir = tempfile::tempdir().unwrap();
        let apps = dir.path().join("Applications");
        std::fs::create_dir(&apps).unwrap();
        let bundle = apps.join("Emblem.app");
        std::fs::create_dir(&bundle).unwrap();
        let linked = dir.path().join("Linked");
        std::os::unix::fs::symlink(&apps, &linked).unwrap();
        let through_link = linked.join("Emblem.app");
        let us = euid();
        let other = if us == 501 { 502 } else { 501 };
        assert_ne!(us, 0, "the test runs as a normal user");
        // Not sticky: the write permission decides, for anyone.
        assert!(can_replace_as(&bundle, us));
        assert!(can_replace_as(&bundle, other));
        assert!(can_replace_as(&through_link, other));
        // Sticky: we own the folder and the bundle, the other user owns neither.
        std::fs::set_permissions(&apps, std::fs::Permissions::from_mode(0o1777)).unwrap();
        assert!(can_replace_as(&bundle, us));
        assert!(
            !can_replace_as(&bundle, other),
            "M2: the sticky rule is asked"
        );
        assert!(
            !can_replace_as(&through_link, other),
            "M4: the sticky bit is read through the link"
        );
        std::fs::set_permissions(&apps, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn has_staged_looks_only_at_our_own_listing() {
        let home = Home::new();
        assert!(!has_staged(&home.updates), "no folder");
        let release = Release::good();
        release.stage(&home.updates);
        assert!(has_staged(&home.updates));
        // Only a tombstone is not a staged build.
        let only = Home::new();
        std::fs::create_dir(&only.updates).unwrap();
        std::fs::set_permissions(&only.updates, std::fs::Permissions::from_mode(0o700)).unwrap();
        staged::write_tombstone(&only.updates, 1_001).unwrap();
        assert!(!has_staged(&only.updates));
        // A folder open to others is not ours to read.
        std::fs::create_dir(only.updates.join("1002")).unwrap();
        std::fs::set_permissions(&only.updates, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(!has_staged(&only.updates));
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

    /// If `open` fails after the exchange the new app is started directly, with the same arguments
    /// and no shell; if it works nothing else is run; if both fail the caller hears of it.
    #[test]
    fn a_failed_open_falls_back_to_starting_the_new_executable_directly() {
        let home = Home::new();
        let target = home.apps.join("Emblem.app");
        std::fs::create_dir_all(target.join("Contents/MacOS")).unwrap();
        std::fs::write(
            target.join("Contents/Info.plist"),
            plist("app.emblem.Emblem", "0.1.1", "0.1.1", "emblem"),
        )
        .unwrap();
        let args: Vec<OsString> = ["--flag", "a b"].iter().map(OsString::from).collect();
        let ran = std::cell::RefCell::new(Vec::<Vec<OsString>>::new());
        let record = |c: &mut std::process::Command| {
            let mut all = vec![c.get_program().to_owned()];
            all.extend(c.get_args().map(OsStr::to_owned));
            ran.borrow_mut().push(all);
        };
        // `open` works: one command.
        assert!(
            relaunch_via(&target, &args, &|c| {
                record(c);
                Ok(true)
            })
            .is_ok()
        );
        assert_eq!(ran.borrow().len(), 1);
        assert_eq!(ran.borrow()[0][0], OsString::from("/usr/bin/open"));
        ran.borrow_mut().clear();
        // `open` fails (cannot start, or exits with a failure): the executable itself, same args.
        let ways_to_fail: [fn() -> io::Result<bool>; 2] =
            [|| Err(io::Error::other("no open")), || Ok(false)];
        for open_fails in ways_to_fail {
            let first = std::cell::Cell::new(true);
            let got = relaunch_via(&target, &args, &|c| {
                record(c);
                if first.replace(false) {
                    open_fails()
                } else {
                    Ok(true)
                }
            });
            assert!(got.is_ok());
            let seen = ran.borrow().clone();
            assert_eq!(seen.len(), 2);
            let exe = target.join("Contents/MacOS/emblem");
            assert_eq!(
                seen[1],
                [exe.into_os_string(), "--flag".into(), "a b".into()].to_vec()
            );
            ran.borrow_mut().clear();
        }
        // Both fail: an error the caller can log.
        assert!(relaunch_via(&target, &args, &|_| Ok(false)).is_err());
        // A bundle with no readable plist has no executable to fall back to.
        let bare = home.apps.join("Bare.app");
        assert!(relaunch_via(&bare, &args, &|_| Ok(false)).is_err());
    }

    /// An executable file `name` in `dir` that runs `body` (a shell script).
    fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    /// #208: the new app is opened only when the old process has gone, because the Dock gives a second
    /// copy an icon of its own. The real command with a process that ends and a stand-in for `open`.
    #[test]
    fn the_new_app_is_opened_only_after_the_old_process_has_gone() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("out");
        let mut old = std::process::Command::new("/bin/sleep")
            .arg("2")
            .spawn()
            .unwrap();
        let pid = old.id();
        // Writes whether the old process was still there, then every word it was given.
        let open = script(
            dir.path(),
            "open",
            &format!(
                "{{ kill -0 {pid} 2>/dev/null && echo there || echo gone; printf '%s\\n' \"$@\"; }} > '{}'",
                out.display()
            ),
        );
        // Words a shell would act on if they were part of the script.
        let args: Vec<OsString> = ["--world", "a b", "$(touch x);\"'*", ""]
            .iter()
            .map(OsString::from)
            .collect();
        let target = Path::new("/no such/It's $HOME.app");
        let mut wait = after_exit_command(pid, &open, target, Path::new("/no/exe"), &args)
            .spawn()
            .unwrap();
        // A group of its own: what ends the old app's group does not end this.
        let own = i32::try_from(wait.id()).unwrap();
        // SAFETY: `getpgid` takes a number and touches no memory.
        assert_eq!(unsafe { libc::getpgid(own) }, own);
        // Longer than the pause after the end, so the pause alone does not pass for the wait.
        std::thread::sleep(std::time::Duration::from_millis(1_600));
        assert!(!out.exists(), "opened while the old process was running");
        old.wait().unwrap();
        // The Dock needs a moment to hear of it.
        std::thread::sleep(std::time::Duration::from_millis(600));
        assert!(!out.exists(), "opened with no pause after the end");
        assert!(wait.wait().unwrap().success());
        assert_eq!(
            std::fs::read_to_string(&out).unwrap(),
            "gone\n-n\n/no such/It's $HOME.app\n--args\n--world\na b\n$(touch x);\"'*\n\n"
        );
    }

    /// With no arguments there is no `--args`; if `open` fails the app's own executable is started
    /// with the same arguments, as it is without the wait.
    #[test]
    fn a_failed_open_after_the_wait_starts_the_executable_itself() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("out");
        let say = |who: &str| format!("printf '%s|' {who} \"$@\" >> '{}'", out.display());
        let open = script(dir.path(), "open", &format!("{}; exit 1", say("open")));
        let exe = script(dir.path(), "exe", &say("exe"));
        // A process that has already gone.
        let mut gone = std::process::Command::new("/usr/bin/true").spawn().unwrap();
        gone.wait().unwrap();
        let target = Path::new("/A.app");
        for (args, want) in [
            (vec![], "open|-n|/A.app|exe|"),
            (
                vec![OsString::from("a b")],
                "open|-n|/A.app|--args|a b|exe|a b|",
            ),
        ] {
            let status = after_exit_command(gone.id(), &open, target, &exe, &args)
                .status()
                .unwrap();
            assert!(status.success());
            assert_eq!(std::fs::read_to_string(&out).unwrap(), want);
            std::fs::remove_file(&out).unwrap();
        }
    }

    /// `relaunch` starts the waiting command for this very process and nothing else, without waiting
    /// for it; only when it cannot be started is the new app opened at once.
    #[test]
    fn relaunch_waits_for_this_process_and_opens_at_once_only_if_it_cannot() {
        let home = Home::new();
        let words = |c: &std::process::Command| {
            let mut all = vec![c.get_program().to_owned()];
            all.extend(c.get_args().map(OsStr::to_owned));
            all
        };
        let args = [OsString::from("--flag")];
        let started = std::cell::RefCell::new(Vec::new());
        let ran = std::cell::RefCell::new(Vec::new());
        let run = |c: &mut std::process::Command| {
            ran.borrow_mut().push(words(c));
            Ok(true)
        };
        let ok = relaunch_with(
            &home.target,
            &args,
            &|c| {
                started.borrow_mut().push(words(c));
                Ok(())
            },
            &run,
        );
        assert!(ok.is_ok());
        assert!(ran.borrow().is_empty(), "opened over the running app");
        let me = std::process::id().to_string();
        let exe = home.target.join("Contents/MacOS/emblem");
        let want: Vec<OsString> = vec![
            "/bin/sh".into(),
            "-c".into(),
            AFTER_EXIT.into(),
            "emblem-reopen".into(),
            me.into(),
            "/usr/bin/open".into(),
            home.target.clone().into(),
            exe.into(),
            "--flag".into(),
        ];
        assert_eq!(*started.borrow(), [want]);
        // It cannot be started: at once, the way it was before.
        let ok = relaunch_with(
            &home.target,
            &args,
            &|_| Err(io::Error::other("no shell")),
            &run,
        );
        assert!(ok.is_ok());
        assert_eq!(ran.borrow().len(), 1);
        assert_eq!(ran.borrow()[0][0], OsString::from("/usr/bin/open"));
    }

    /// Restart now (#213): the same waiting command, and an error when it cannot be started, so the
    /// caller does not quit. Opened over the running app the new one would only end.
    #[test]
    fn a_restart_that_cannot_wait_is_an_error_and_opens_nothing() {
        let home = Home::new();
        let started = std::cell::Cell::new(0);
        let ok = reopen_with(&home.target, &[], &|c| {
            started.set(started.get() + 1);
            assert_eq!(c.get_program(), "/bin/sh");
            Ok(())
        });
        assert!(ok.is_ok());
        assert_eq!(started.get(), 1);
        let no = reopen_with(&home.target, &[], &|_| Err(io::Error::other("no shell")));
        assert!(no.is_err());
        let gone = home.apps.join("Gone.app");
        assert!(reopen_with(&gone, &[], &|_| panic!("no such app")).is_err());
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
