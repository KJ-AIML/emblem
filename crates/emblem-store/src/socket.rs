//! Where the script socket of a world is, and what the folder it may land in must be (ADR-001
//! F13, R9): the one rule that the app (which binds the socket), `emblem-bench` and `emblem-mcp`
//! (which connect to it) share.
//!
//! - The socket is `<profile>/script.sock` when that path fits in `sun_path`; the profile folder
//!   is the world's own, made by us, and the existing rules stand there.
//! - Otherwise it is `<tmp>/emblem-<name>.sock` in the per-user temporary folder: `$TMPDIR` when
//!   that is set (non-empty, absolute), else what the system names (`user_temp_dir` in
//!   `emblem-sys-mac`, which the caller passes in: this crate has no FFI). When neither is there
//!   no socket is opened: there is never a fall back to a folder everyone can write. A client
//!   (`client_socket_path`) uses `$TMPDIR` only and says what to set when it has none.
//! - A server that puts its socket in that folder first checks the folder (`check_socket_dir`): a
//!   real folder (not a link), owned by the user running it, mode exactly `0700`. A client does
//!   not need the check: it verifies who is on the other end of the socket instead.

use std::ffi::OsStr;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};

use emblem_primitives::World;

/// The file name of the script socket in the profile folder.
pub const SCRIPT_SOCKET_FILE: &str = "script.sock";

/// The longest path a Unix socket may have on macOS: `sun_path` holds 104 bytes, the last of
/// which is the NUL.
pub const MAX_SOCKET_PATH: usize = 103;

/// The mode the folder of a socket in the temporary folder must have: the owner only.
pub const SOCKET_DIR_MODE: u32 = 0o700;

/// Which folder a world's socket goes in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SocketPlace {
    /// The whole path, in the world's own profile folder.
    Profile(PathBuf),
    /// The profile path is too long: this file name, in the per-user temporary folder.
    Tmp { file: String },
}

/// Where the script socket of `world` lives (see the module docs): the profile folder when
/// `<profile_dir>/script.sock` fits in `MAX_SOCKET_PATH` bytes, else a file in the temporary
/// folder (`emblem-<name>.sock`, `emblem.sock` for the real world). Pure.
pub fn script_socket_place(profile_dir: &Path, world: &World) -> SocketPlace {
    let own = profile_dir.join(SCRIPT_SOCKET_FILE);
    if own.as_os_str().len() <= MAX_SOCKET_PATH {
        return SocketPlace::Profile(own);
    }
    SocketPlace::Tmp {
        file: match world {
            World::Real => "emblem.sock".to_owned(),
            World::Named(name) => format!("emblem-{}.sock", name.as_str()),
        },
    }
}

/// The path of the script socket of `world` when the temporary folder is `tmp`: the rule that the
/// app and the CLIs share. `None` when the path does not fit in `sun_path` either way. Pure.
pub fn script_socket_path(profile_dir: &Path, world: &World, tmp: &Path) -> Option<PathBuf> {
    match script_socket_place(profile_dir, world) {
        SocketPlace::Profile(path) => Some(path),
        SocketPlace::Tmp { file } => {
            Some(tmp.join(file)).filter(|p| p.as_os_str().len() <= MAX_SOCKET_PATH)
        }
    }
}

/// The named pipe of `world` on Windows, where a socket is not a file: `\\.\pipe\emblem-<name>`,
/// `\\.\pipe\emblem` for the real world. The rule that the app and the CLIs share. Pipe names are
/// shared by the whole machine, so a second user running the same world gets no pipe (the name is
/// taken), and a client checks who made the one it finds. Pure.
pub fn script_pipe_name(world: &World) -> String {
    match world {
        World::Real => r"\\.\pipe\emblem".to_owned(),
        World::Named(name) => format!(r"\\.\pipe\emblem-{}", name.as_str()),
    }
}

/// The per-user temporary folder a socket may go in: `$TMPDIR` (`env_tmpdir`) when it is set to a
/// non-empty absolute path, else what the system names (`user_temp`, asked only then), else
/// `None`. Never `/tmp`: the standard library's own answer when `$TMPDIR` is unset is a folder
/// every user can write. Pure apart from `user_temp`.
pub fn socket_tmp_dir(
    env_tmpdir: Option<&OsStr>,
    user_temp: impl FnOnce() -> Option<PathBuf>,
) -> Option<PathBuf> {
    // An empty `$TMPDIR` is not absolute either, so it falls through to the system's folder.
    env_tmpdir
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| user_temp().filter(|p| p.is_absolute()))
}

/// The socket path a client (`emblem-bench`, `emblem-mcp`) connects to: the profile folder's when
/// that fits, else in the folder `$TMPDIR` names (`env_tmpdir`, when absolute). A client does **not**
/// ask the system for the per-user folder, as the app does (`socket_tmp_dir`): that call lives in
/// `emblem-sys-mac`, which carries the window stack, and a CLI should not. With no usable `$TMPDIR`
/// (the rare case: the profile path is too long for `sun_path` and `$TMPDIR` is unset, empty or
/// relative) the error says what to set. It is a sentence for the person.
pub fn client_socket_path(
    profile_dir: &Path,
    world: &World,
    env_tmpdir: Option<&OsStr>,
) -> Result<PathBuf, String> {
    match script_socket_place(profile_dir, world) {
        SocketPlace::Profile(path) => Ok(path),
        SocketPlace::Tmp { .. } => {
            let tmp = env_tmpdir
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .ok_or_else(|| {
                    "the socket does not fit in the profile folder, so Emblem put it in its per-user \
                     temporary folder, and TMPDIR is not set here: set TMPDIR to the folder Emblem \
                     uses (it logs `script socket: <path>` when it starts; on this Mac `getconf \
                     DARWIN_USER_TEMP_DIR` prints it)"
                        .to_owned()
                })?;
            script_socket_path(profile_dir, world, &tmp)
                .ok_or_else(|| "no socket path fits in sun_path (104 bytes)".to_owned())
        }
    }
}

/// Why a folder may not hold the socket.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SocketDirProblem {
    #[error("it cannot be read: {0}")]
    Unreadable(String),
    #[error("it is not a folder")]
    NotAFolder,
    #[error("it is a link, not a folder")]
    IsALink,
    #[error("it belongs to user {owner}, not to the user running Emblem")]
    NotOurs { owner: u32 },
    #[error("its mode is {mode:04o}, not 0700 (other users could reach it)")]
    Mode { mode: u32 },
}

/// The pure decision over what `lstat` said of the folder: a real folder (not a link), owned by
/// `ours`, with permission bits exactly `0700` (no group or other bit, no setuid, setgid or
/// sticky bit). `owner` and `mode` are the folder's uid and `st_mode` (the file type bits are
/// ignored).
pub fn socket_dir_problem(
    owner: u32,
    mode: u32,
    is_link: bool,
    is_dir: bool,
    ours: u32,
) -> Option<SocketDirProblem> {
    if is_link {
        return Some(SocketDirProblem::IsALink);
    }
    if !is_dir {
        return Some(SocketDirProblem::NotAFolder);
    }
    if owner != ours {
        return Some(SocketDirProblem::NotOurs { owner });
    }
    let bits = mode & 0o7777;
    (bits != SOCKET_DIR_MODE).then_some(SocketDirProblem::Mode { mode: bits })
}

/// Checks the folder `dir` (`lstat` of the path without a trailing slash, so a link is seen as one)
/// with `socket_dir_problem`, for the user `ours`.
#[cfg(unix)]
pub fn check_socket_dir(dir: &Path, ours: u32) -> Result<(), SocketDirProblem> {
    // A trailing slash makes `lstat` follow a link: the path is looked at without it (the system
    // writes its per-user folder with one).
    let dir: PathBuf = dir.components().collect();
    let meta = std::fs::symlink_metadata(&dir)
        .map_err(|e| SocketDirProblem::Unreadable(e.kind().to_string()))?;
    match socket_dir_problem(
        meta.uid(),
        meta.mode(),
        meta.file_type().is_symlink(),
        meta.file_type().is_dir(),
        ours,
    ) {
        Some(problem) => Err(problem),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::os::unix::fs::{PermissionsExt as _, symlink};

    const ME: u32 = 501;

    /// A temporary folder with the mode `mode`.
    #[cfg(unix)]
    fn folder_with(mode: u32) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(mode)).unwrap();
        dir
    }

    #[cfg(unix)]
    fn our_uid() -> u32 {
        std::fs::metadata(tempfile::tempdir().unwrap().path())
            .unwrap()
            .uid()
    }

    /// No test world's pipe is the real one, whatever its name.
    #[test]
    fn a_pipe_is_named_for_its_world() {
        let named = |n: &str| script_pipe_name(&World::parse(n).unwrap());
        assert_eq!(named("t1"), r"\\.\pipe\emblem-t1");
        assert_eq!(named("real"), r"\\.\pipe\emblem-real");
        assert_eq!(script_pipe_name(&World::Real), r"\\.\pipe\emblem");
    }

    #[test]
    fn fallback_dir_must_be_ours_0700() {
        // The decision, as a table over (owner, mode, link, folder).
        let table: [(u32, u32, bool, bool, Option<SocketDirProblem>); 13] = [
            (ME, 0o40700, false, true, None),
            (ME, 0o700, false, true, None),
            (
                ME,
                0o40755,
                false,
                true,
                Some(SocketDirProblem::Mode { mode: 0o755 }),
            ),
            (
                ME,
                0o40770,
                false,
                true,
                Some(SocketDirProblem::Mode { mode: 0o770 }),
            ),
            (
                ME,
                0o40777,
                false,
                true,
                Some(SocketDirProblem::Mode { mode: 0o777 }),
            ),
            (
                ME,
                0o41777,
                false,
                true,
                Some(SocketDirProblem::Mode { mode: 0o1777 }),
            ),
            (
                ME,
                0o40701,
                false,
                true,
                Some(SocketDirProblem::Mode { mode: 0o701 }),
            ),
            (
                ME,
                0o40500,
                false,
                true,
                Some(SocketDirProblem::Mode { mode: 0o500 }),
            ),
            (
                ME,
                0o42700,
                false,
                true,
                Some(SocketDirProblem::Mode { mode: 0o2700 }),
            ),
            // Not ours, though the mode is right (a root-owned or another user's folder).
            (
                0,
                0o40700,
                false,
                true,
                Some(SocketDirProblem::NotOurs { owner: 0 }),
            ),
            (
                ME + 1,
                0o40700,
                false,
                true,
                Some(SocketDirProblem::NotOurs { owner: ME + 1 }),
            ),
            // A link, even to a good folder (the link itself is what `lstat` shows).
            (ME, 0o120755, true, false, Some(SocketDirProblem::IsALink)),
            // A file.
            (
                ME,
                0o100700,
                false,
                false,
                Some(SocketDirProblem::NotAFolder),
            ),
        ];
        for (owner, mode, link, dir, want) in table {
            assert_eq!(
                socket_dir_problem(owner, mode, link, dir, ME),
                want,
                "{owner} {mode:o} link {link} dir {dir}"
            );
        }

        // The real call, on folders this test makes.
        #[cfg(unix)]
        {
            let me = our_uid();
            let good = folder_with(0o700);
            assert_eq!(check_socket_dir(good.path(), me), Ok(()));
            for (mode, bits) in [
                (0o755, 0o755),
                (0o770, 0o770),
                (0o777, 0o777),
                (0o750, 0o750),
            ] {
                let dir = folder_with(mode);
                assert_eq!(
                    check_socket_dir(dir.path(), me),
                    Err(SocketDirProblem::Mode { mode: bits }),
                    "{mode:o}"
                );
            }
            // Not ours: the same good folder, asked about for another user.
            assert_eq!(
                check_socket_dir(good.path(), me.wrapping_add(1)),
                Err(SocketDirProblem::NotOurs { owner: me })
            );
            // A link to a good folder is refused, though the folder it points at is fine.
            let holder = tempfile::tempdir().unwrap();
            let link = holder.path().join("link");
            symlink(good.path(), &link).unwrap();
            assert_eq!(check_socket_dir(&link, me), Err(SocketDirProblem::IsALink));
            // The same with a trailing slash, which makes `lstat` follow a link (the system's own
            // per-user folder is written with one).
            let mut with_slash = link.as_os_str().to_owned();
            with_slash.push("/");
            assert_eq!(
                check_socket_dir(Path::new(&with_slash), me),
                Err(SocketDirProblem::IsALink)
            );
            let mut good_slash = good.path().as_os_str().to_owned();
            good_slash.push("/");
            assert_eq!(check_socket_dir(Path::new(&good_slash), me), Ok(()));
            // A file, and a path that is not there.
            let file = holder.path().join("file");
            std::fs::write(&file, b"x").unwrap();
            assert_eq!(
                check_socket_dir(&file, me),
                Err(SocketDirProblem::NotAFolder)
            );
            assert!(matches!(
                check_socket_dir(&holder.path().join("missing"), me),
                Err(SocketDirProblem::Unreadable(_))
            ));
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_temporary_folder_decision_table() {
        let env = |s: &'static str| Some(OsStr::new(s));
        let sys = || Some(PathBuf::from("/var/folders/ab/cd/T/"));
        let none = || None::<PathBuf>;
        let boom = || -> Option<PathBuf> { panic!("the system was asked though $TMPDIR is good") };
        // $TMPDIR set and absolute: used, the system is not asked.
        assert_eq!(
            socket_tmp_dir(env("/private/var/T"), boom),
            Some(PathBuf::from("/private/var/T"))
        );
        // Unset: the system's.
        assert_eq!(
            socket_tmp_dir(None, sys),
            Some(PathBuf::from("/var/folders/ab/cd/T/"))
        );
        // Set but empty, or relative: the system's, never the bad value.
        for bad in ["", "tmp", "./t", "~/t"] {
            assert_eq!(
                socket_tmp_dir(env(bad), sys),
                Some(PathBuf::from("/var/folders/ab/cd/T/")),
                "{bad:?}"
            );
        }
        // Nothing from either: no folder (never /tmp).
        assert_eq!(socket_tmp_dir(None, none), None);
        assert_eq!(socket_tmp_dir(env(""), none), None);
        assert_eq!(socket_tmp_dir(env("relative"), none), None);
        // A relative answer from the system is not taken either.
        assert_eq!(socket_tmp_dir(None, || Some(PathBuf::from("T/"))), None);
    }

    #[test]
    fn the_place_follows_the_length_of_the_profile_path() {
        let t1 = World::parse("t1").unwrap();
        let short = Path::new("/Users/me/Library/Application Support/Emblem (t1)");
        assert_eq!(
            script_socket_place(short, &t1),
            SocketPlace::Profile(short.join("script.sock"))
        );
        let long = PathBuf::from(format!("/Users/{}", "h".repeat(90)));
        assert_eq!(
            script_socket_place(&long, &t1),
            SocketPlace::Tmp {
                file: "emblem-t1.sock".to_owned()
            }
        );
        assert_eq!(
            script_socket_place(&long, &World::Real),
            SocketPlace::Tmp {
                file: "emblem.sock".to_owned()
            }
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_client_looks_in_the_temporary_folder_only_when_it_must() {
        let t1 = World::parse("t1").unwrap();
        let short = Path::new("/Users/me/Library/Application Support/Emblem (t1)");
        // The profile folder holds it: `$TMPDIR` is not needed.
        assert_eq!(
            client_socket_path(short, &t1, None),
            Ok(short.join("script.sock"))
        );
        let long = PathBuf::from(format!("/Users/{}", "h".repeat(90)));
        assert_eq!(
            client_socket_path(&long, &t1, Some(OsStr::new("/var/T"))),
            Ok(PathBuf::from("/var/T/emblem-t1.sock"))
        );
        // The client does not ask the system for a folder: with no usable `$TMPDIR` it says what to
        // set, and nothing else (the same words for unset, empty and relative).
        for env in [None, Some(OsStr::new("")), Some(OsStr::new("relative/T"))] {
            let err = client_socket_path(&long, &t1, env).unwrap_err();
            assert!(
                err.contains("set TMPDIR to the folder Emblem uses"),
                "{err}"
            );
            assert!(err.contains("getconf DARWIN_USER_TEMP_DIR"), "{err}");
        }
        // A temporary folder whose path is itself too long.
        let deep = format!("/{}", "t".repeat(100));
        let err = client_socket_path(&long, &t1, Some(OsStr::new(&deep))).unwrap_err();
        assert!(err.contains("sun_path"), "{err}");
    }
}
