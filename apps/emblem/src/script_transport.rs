//! What the script socket (`script`) needs of the operating system, as one small trait: a Unix
//! socket on the Mac, a named pipe on Windows (parity `G-05`). The protocol, the caps, the threads
//! and the router are `script`'s, and the same on both.
//!
//! | | Mac | Windows |
//! |---|---|---|
//! | Address | `<profile>/script.sock`, or in the per-user temporary folder | `\\.\pipe\emblem-<world>` |
//! | Who may connect | mode `0600`, then `getpeereid` | the pipe's DACL: one entry, the user running us |
//! | Left behind by a kill | the socket's file, until the next launch | nothing |
//! | A client that closes only its writing side | still gets the answers that are ready | not possible: a pipe has no half-close |

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use emblem_primitives::World;
use serde_json::Value;

/// Takes a listener's address away, so that no client connects to a browser that is going away.
pub type Remover = Box<dyn Fn() -> io::Result<()> + Send + Sync>;

/// Local connections between processes of one user.
pub trait Transport {
    type Listener: Send + 'static;
    type Stream: Read + Write + Send + Sync + 'static;
    /// A user account, as the system names it.
    type User: PartialEq + std::fmt::Display + Send + 'static;

    /// Where the socket of `world` is. `tmp` gives the per-user temporary folder (asked only when it
    /// is needed) and `ours` is the user running us.
    fn address(
        world: &World,
        profile_dir: &Path,
        tmp: &dyn Fn() -> Option<PathBuf>,
        ours: &Self::User,
    ) -> io::Result<PathBuf>;

    /// Listens at `path`, for the user running us alone.
    fn bind(path: &Path) -> io::Result<Self::Listener>;

    fn remover(listener: &Self::Listener, path: &Path) -> Remover;

    /// Waits for the next connection. `None` once the listener has ended.
    fn next(listener: &Self::Listener) -> Option<io::Result<Self::Stream>>;

    /// The same connection, for another thread.
    fn another(stream: &Self::Stream) -> io::Result<Self::Stream>;

    /// Ends the connection for every thread that holds it. What was written before can still be
    /// read by the peer. Never waits.
    fn end(stream: &Self::Stream);

    /// The most a write to `stream` may wait.
    fn write_within(stream: &Self::Stream, within: Duration) -> io::Result<()>;

    /// The user on the other end of an accepted connection.
    fn peer(stream: &Self::Stream) -> io::Result<Self::User>;

    /// The user running us.
    fn us() -> io::Result<Self::User>;

    /// Who is on the other end, for the approval bar (ADR-010 decision 3): `{pid, path, signing}`,
    /// or `None` where the platform cannot tell.
    fn label(stream: &Self::Stream) -> Option<Value>;
}

#[cfg(unix)]
pub use unix::Unix as Os;

#[cfg(windows)]
pub use pipe::Pipe as Os;

#[cfg(unix)]
pub mod unix {
    use std::net::Shutdown;
    use std::os::unix::fs::PermissionsExt as _;
    use std::os::unix::net::{UnixListener, UnixStream};

    use super::{Duration, Path, PathBuf, Remover, Transport, Value, World, io};

    /// The socket's file mode: the owner only.
    pub const SOCKET_MODE: u32 = 0o600;

    pub struct Unix;

    impl Transport for Unix {
        type Listener = UnixListener;
        type Stream = UnixStream;
        type User = u32;

        /// The profile folder's path when it fits, else a file in the per-user temporary folder,
        /// which must be ours with mode `0700` (see the docs of `script`).
        fn address(
            world: &World,
            profile_dir: &Path,
            tmp: &dyn Fn() -> Option<PathBuf>,
            ours: &u32,
        ) -> io::Result<PathBuf> {
            match emblem_store::script_socket_place(profile_dir, world) {
                emblem_store::SocketPlace::Profile(path) => Ok(path),
                emblem_store::SocketPlace::Tmp { .. } => {
                    let dir = tmp().ok_or_else(|| {
                        io::Error::other(
                            "the socket does not fit in the profile folder and there is no per-user \
                             temporary folder ($TMPDIR is unset and the system names none): no socket",
                        )
                    })?;
                    emblem_store::check_socket_dir(&dir, *ours).map_err(|e| {
                        io::Error::new(
                            io::ErrorKind::PermissionDenied,
                            format!(
                                "{}: not a folder a socket may go in: {e}: no socket",
                                dir.display()
                            ),
                        )
                    })?;
                    emblem_store::script_socket_path(profile_dir, world, &dir).ok_or_else(|| {
                        io::Error::new(
                            io::ErrorKind::InvalidInput,
                            "no socket path fits in sun_path (104 bytes)",
                        )
                    })
                }
            }
        }

        /// A stale file at `path` is removed first, and the socket is made `0600` once bound.
        fn bind(path: &Path) -> io::Result<UnixListener> {
            match std::fs::remove_file(path) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
            let listener = UnixListener::bind(path)?;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(SOCKET_MODE))?;
            Ok(listener)
        }

        /// Removes the socket's file. The accept thread stays blocked until the process ends.
        fn remover(_: &UnixListener, path: &Path) -> Remover {
            let path = path.to_path_buf();
            Box::new(move || match std::fs::remove_file(&path) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            })
        }

        fn next(listener: &UnixListener) -> Option<io::Result<UnixStream>> {
            Some(listener.accept().map(|(stream, _)| stream))
        }

        fn another(stream: &UnixStream) -> io::Result<UnixStream> {
            stream.try_clone()
        }

        fn end(stream: &UnixStream) {
            // Err when the peer has already gone: closed either way.
            let _closed = stream.shutdown(Shutdown::Both);
        }

        fn write_within(stream: &UnixStream, within: Duration) -> io::Result<()> {
            stream.set_write_timeout(Some(within))
        }

        /// The peer's effective uid (`getpeereid`).
        fn peer(stream: &UnixStream) -> io::Result<u32> {
            nix::unistd::getpeereid(stream)
                .map(|(uid, _gid)| uid.as_raw())
                .map_err(io::Error::from)
        }

        fn us() -> io::Result<u32> {
            Ok(nix::unistd::getuid().as_raw())
        }

        fn label(stream: &UnixStream) -> Option<Value> {
            crate::platform::peer_label(stream)
        }
    }
}

#[cfg(windows)]
pub mod pipe {
    use emblem_sys_win::pipe::{PipeListener, PipeStream, our_user};

    use super::{Duration, Path, PathBuf, Remover, Transport, Value, World, io};

    pub struct Pipe;

    impl Transport for Pipe {
        type Listener = PipeListener;
        type Stream = PipeStream;
        /// A SID (`S-1-5-21-...`).
        type User = String;

        fn address(
            world: &World,
            _: &Path,
            _: &dyn Fn() -> Option<PathBuf>,
            _: &String,
        ) -> io::Result<PathBuf> {
            Ok(PathBuf::from(emblem_store::script_pipe_name(world)))
        }

        fn bind(path: &Path) -> io::Result<PipeListener> {
            PipeListener::bind(path)
        }

        fn remover(listener: &PipeListener, _: &Path) -> Remover {
            let stopper = listener.stopper();
            Box::new(move || {
                stopper.stop();
                Ok(())
            })
        }

        fn next(listener: &PipeListener) -> Option<io::Result<PipeStream>> {
            listener.incoming().next()
        }

        fn another(stream: &PipeStream) -> io::Result<PipeStream> {
            stream.try_clone()
        }

        fn end(stream: &PipeStream) {
            stream.shutdown();
        }

        fn write_within(stream: &PipeStream, within: Duration) -> io::Result<()> {
            stream.set_write_timeout(Some(within))
        }

        /// The one account the pipe lets in: its owner (`PipeListener::bind`). Windows has checked
        /// the client against it already, when it opened the pipe.
        fn peer(stream: &PipeStream) -> io::Result<String> {
            stream.owner()
        }

        fn us() -> io::Result<String> {
            our_user()
        }

        /// Not read yet (MCP Phase 3h, step 2): the approval bar says the program is unknown.
        fn label(_: &PipeStream) -> Option<Value> {
            None
        }
    }
}
