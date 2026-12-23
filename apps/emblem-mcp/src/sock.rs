//! The connection to Emblem as each system has it: a Unix socket on the Mac, a named pipe on Windows
//! (parity `G-05`; the server's side is `apps/emblem/src/script_transport.rs`). The two stream types
//! have the same calls, so everything above this file is one code.

#[cfg(unix)]
pub use unix::*;
#[cfg(windows)]
pub use win::*;

#[cfg(unix)]
mod unix {
    use std::io;
    use std::path::PathBuf;

    use emblem_primitives::World;

    #[cfg(test)]
    pub use std::os::unix::net::UnixListener as Listener;
    pub use std::os::unix::net::UnixStream as Stream;

    /// A user of this machine: the uid.
    pub type User = u32;

    /// The user who serves `stream` (`getpeereid`).
    pub fn peer(stream: &Stream) -> io::Result<User> {
        nix::unistd::getpeereid(stream)
            .map(|(uid, _gid)| uid.as_raw())
            .map_err(io::Error::from)
    }

    /// The user running us.
    pub fn us() -> io::Result<User> {
        Ok(nix::unistd::getuid().as_raw())
    }

    /// Reads from now on give what is there and never wait.
    pub fn read_without_waiting(stream: &Stream) -> io::Result<()> {
        stream.set_nonblocking(true)
    }

    /// The socket of `world` and its profile folder, the way the app finds them (`HOME`, and
    /// `TMPDIR` when the socket does not fit in the profile folder).
    pub fn locate(world: &World) -> Result<(PathBuf, PathBuf), String> {
        let home = std::env::var_os("HOME")
            .filter(|h| !h.is_empty())
            .map(PathBuf::from)
            .ok_or_else(|| "HOME is not set".to_owned())?;
        locate_in(&home, std::env::var_os("TMPDIR").as_deref(), world)
    }

    /// `locate` for the given `HOME` and `TMPDIR`. It does not ask the system for a folder when there
    /// is no `TMPDIR` (that would link the window stack into a headless program): it says what to set.
    pub fn locate_in(
        home: &std::path::Path,
        tmpdir: Option<&std::ffi::OsStr>,
        world: &World,
    ) -> Result<(PathBuf, PathBuf), String> {
        let profile = emblem_store::profile_dir(home, world);
        let socket = emblem_store::client_socket_path(&profile, world, tmpdir)?;
        Ok((socket, profile))
    }

    /// An address for a test's listener in the test's own folder.
    #[cfg(test)]
    pub fn test_address(dir: &std::path::Path) -> PathBuf {
        dir.join("script.sock")
    }
}

#[cfg(windows)]
mod win {
    use std::io;
    use std::path::PathBuf;
    use std::time::Duration;

    use emblem_primitives::World;

    #[cfg(test)]
    pub use emblem_sys_win::pipe::PipeListener as Listener;
    pub use emblem_sys_win::pipe::PipeStream as Stream;

    /// A user of this machine: the SID.
    pub type User = String;

    /// The user who serves `stream`: the pipe's owner, whom only that user's own process can set.
    pub fn peer(stream: &Stream) -> io::Result<User> {
        stream.owner()
    }

    /// The user running us.
    pub fn us() -> io::Result<User> {
        emblem_sys_win::pipe::our_user()
    }

    /// Reads from now on give what is there and never wait.
    pub fn read_without_waiting(stream: &Stream) -> io::Result<()> {
        stream.set_read_timeout(Some(Duration::ZERO))
    }

    /// The pipe of `world` and its profile folder, the way the app finds them (`LOCALAPPDATA`).
    pub fn locate(world: &World) -> Result<(PathBuf, PathBuf), String> {
        let root =
            emblem_store::data_root(emblem_store::Platform::Windows, |k| std::env::var_os(k))
                .ok_or_else(|| "LOCALAPPDATA is not set".to_owned())?;
        Ok((
            PathBuf::from(emblem_store::script_pipe_name(world)),
            emblem_store::profile_dir_in(&root, world),
        ))
    }

    /// An address for a test's listener: a pipe nobody else has.
    #[cfg(test)]
    pub fn test_address(_: &std::path::Path) -> PathBuf {
        emblem_sys_win::pipe::unique_path("client")
    }
}
