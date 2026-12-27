//! Named pipes for the script socket (parity `G-05`, MCP Phase 3h): what `UnixListener` and
//! `UnixStream` are on the Mac, in the same shape, so the server and its clients are one code.
//!
//! **Who gets in.** `bind` gives the pipe a DACL with one entry, the user running us, who also owns
//! it, and a medium integrity label that a lower process (a sandboxed renderer) can neither read nor
//! write. Windows applies both when a client opens the pipe, so nobody else ever connects: that is
//! the Unix socket's `0600` and its `getpeereid` check. Clients on other machines are rejected. A
//! client asks `owner` who made the pipe before it sends anything: another user can take the name
//! first (names are shared by the whole machine) but cannot make us its owner. A server learns no
//! more from a client than its identity (`SECURITY_IDENTIFICATION`).
//!
//! **Overlapped.** A synchronous pipe handle runs one call at a time: a write waits for a read that
//! is waiting for the peer. Every call here is overlapped and waits for its own event, for the
//! stream's end (`shutdown`) or for the time allowed.
//!
//! **The end.** `shutdown` never waits: it wakes every call and lets the handle go, which closes
//! when the last call has let go of it. What was written before stays readable for the peer
//! (`DisconnectNamedPipe` would throw it away, and the client would never read why it was refused).
//! A pipe has no half-close: a client that closes its writing side has closed.

#![allow(unsafe_code)]

use std::io::{self, Read, Write};
use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    ERROR_IO_PENDING, ERROR_NO_DATA, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED,
    ERROR_PIPE_NOT_CONNECTED, GENERIC_READ, GENERIC_WRITE, HANDLE, HLOCAL, LocalFree,
    WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo,
    SDDL_REVISION_1, SE_KERNEL_OBJECT,
};
use windows::Win32::Security::{
    GetTokenInformation, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
    SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, FILE_SHARE_NONE,
    OPEN_EXISTING, PIPE_ACCESS_DUPLEX, ReadFile, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT,
    WriteFile,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientProcessId, PIPE_READMODE_BYTE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
    WaitNamedPipeW,
};
use windows::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, INFINITE, OpenProcessToken, SetEvent, WaitForMultipleObjects,
};
use windows::core::{HRESULT, HSTRING, PWSTR};

/// Where every pipe's name starts. Any other path is refused: it could be an ordinary file.
const PREFIX: &str = r"\\.\pipe\";

/// The buffer Windows keeps for each direction of a connection, and the most one call moves.
const BUFFER: u32 = 64 * 1024;
const CHUNK: usize = 64 * 1024;

/// How long `connect` keeps trying while every instance of the pipe is taken: the server makes the
/// next one as soon as it has accepted, so this only runs out when the server is stuck.
const CONNECT_PATIENCE: Duration = Duration::from_secs(5);

fn raw(handle: &OwnedHandle) -> HANDLE {
    HANDLE(handle.as_raw_handle())
}

/// A windows-rs error as the `io::Error` of its Win32 code, so that its kind is the usual one.
fn io_error(e: &windows::core::Error) -> io::Error {
    if is(e, ERROR_PIPE_NOT_CONNECTED.to_hresult()) {
        return io::ErrorKind::BrokenPipe.into();
    }
    io::Error::from_raw_os_error(e.code().0 & 0xFFFF)
}

fn is(e: &windows::core::Error, code: HRESULT) -> bool {
    e.code() == code
}

fn pipe_name(path: &Path) -> io::Result<HSTRING> {
    let name = path.to_str().unwrap_or_default();
    match name.strip_prefix(PREFIX) {
        Some(rest) if !rest.is_empty() && !name.contains('\0') => Ok(HSTRING::from(name)),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            r"a pipe's name starts with \\.\pipe\",
        )),
    }
}

/// A manual-reset event, not set.
fn event() -> io::Result<OwnedHandle> {
    // SAFETY: no attributes and no name; the handle returned is new and ours alone.
    unsafe {
        CreateEventW(None, true, false, None)
            .map(|h| OwnedHandle::from_raw_handle(h.0))
            .map_err(|e| io_error(&e))
    }
}

fn set(event: &OwnedHandle) {
    // SAFETY: a live event of ours. It fails only for a handle that is not one.
    let _set = unsafe { SetEvent(raw(event)) };
}

/// Runs one overlapped call on `handle` and waits for it, for at most `within` milliseconds or until
/// `stop` is set (`Ok(None)`). `start` begins the call with the `OVERLAPPED` given. The call has
/// ended, one way or the other, when this returns, so the `OVERLAPPED` and `start`'s buffer are not
/// in use any more.
fn overlapped(
    handle: &OwnedHandle,
    stop: &OwnedHandle,
    within: u32,
    start: impl FnOnce(HANDLE, *mut OVERLAPPED) -> windows::core::Result<()>,
) -> io::Result<Option<usize>> {
    let done = event()?;
    let mut call = OVERLAPPED {
        hEvent: raw(&done),
        ..OVERLAPPED::default()
    };
    let call = &raw mut call;
    let mut cut: Option<io::Result<Option<usize>>> = None;
    match start(raw(handle), call) {
        Ok(()) => {}
        Err(e) if is(&e, ERROR_IO_PENDING.to_hresult()) => {
            // SAFETY: both handles are live events for the length of the call.
            let woken = unsafe { WaitForMultipleObjects(&[raw(&done), raw(stop)], false, within) };
            if woken != WAIT_OBJECT_0 {
                cut = Some(if woken == WAIT_TIMEOUT {
                    Err(io::ErrorKind::TimedOut.into())
                } else {
                    Ok(None)
                });
                // SAFETY: `call` is the pending call on this handle. It fails when the call has
                // just ended by itself, which the wait below then finds.
                let _cancelled = unsafe { CancelIoEx(raw(handle), Some(call.cast_const())) };
            }
        }
        Err(e) => return Err(io_error(&e)),
    }
    let mut moved = 0_u32;
    // SAFETY: `call` was started on `handle`, and both live until this returns; it waits for the
    // call's end, so nothing writes to `call` or the buffer afterwards.
    let ended =
        unsafe { GetOverlappedResult(raw(handle), call.cast_const(), &raw mut moved, true) };
    match ended {
        // It ended by itself, perhaps just as it was cut: what it moved counts.
        Ok(()) => Ok(Some(usize::try_from(moved).unwrap_or(usize::MAX))),
        Err(e) => cut.unwrap_or_else(|| Err(io_error(&e))),
    }
}

/// Memory that Windows allocated for us with `LocalAlloc`.
struct Local(*mut core::ffi::c_void);

impl Drop for Local {
    fn drop(&mut self) {
        // SAFETY: given by a call that says to free it with `LocalFree`, once.
        let _freed = unsafe { LocalFree(Some(HLOCAL(self.0))) };
    }
}

/// A SID in its string form (`S-1-5-21-...`).
fn sid_text(sid: PSID) -> io::Result<String> {
    let mut text = PWSTR::null();
    // SAFETY: `sid` is valid (the callers got it from Windows and still hold its memory), and `text`
    // receives a string we free.
    unsafe {
        ConvertSidToStringSidW(sid, &raw mut text).map_err(|e| io_error(&e))?;
        let _memory = Local(text.0.cast());
        text.to_string().map_err(io::Error::other)
    }
}

/// The user running this process, as a SID string.
pub fn our_user() -> io::Result<String> {
    let mut token = HANDLE::default();
    // SAFETY: the pseudo handle of this process, and a place for the token.
    unsafe {
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw mut token)
            .map_err(|e| io_error(&e))?;
    }
    user_of(token)
}

/// The user `token` is for, as a SID string. `token` must be the caller's own; it is closed here.
pub(crate) fn user_of(token: HANDLE) -> io::Result<String> {
    // SAFETY: an open token the caller hands over.
    let token = unsafe { OwnedHandle::from_raw_handle(token.0) };
    // `TOKEN_USER` and the SID it points to: at most 84 bytes, and aligned as the struct needs.
    let mut memory = [0_u64; 16];
    let size = u32::try_from(size_of_val(&memory)).unwrap_or(0);
    let mut used = 0_u32;
    // SAFETY: `memory` is `size` bytes, aligned for `TOKEN_USER`, and lives until the SID is read.
    unsafe {
        GetTokenInformation(
            raw(&token),
            TokenUser,
            Some(memory.as_mut_ptr().cast()),
            size,
            &raw mut used,
        )
        .map_err(|e| io_error(&e))?;
        let user = memory.as_ptr().cast::<TOKEN_USER>().read();
        sid_text(user.User.Sid)
    }
}

/// Who may do what with a pipe of `user` (SDDL): owned by `user`; one entry, full access for `user`,
/// nothing inherited; and no reading, writing or executing from below medium integrity.
fn descriptor(user: &str) -> String {
    format!("O:{user}D:P(A;;GA;;;{user})S:(ML;;NWNRNX;;;ME)")
}

/// A new instance of the pipe `name`. The `first` one fails when the name is taken.
fn instance(name: &HSTRING, user: &str, first: bool) -> io::Result<OwnedHandle> {
    let mut security = PSECURITY_DESCRIPTOR::default();
    // SAFETY: a NUL-terminated string and a place for the descriptor, which we free.
    let _memory = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            &HSTRING::from(descriptor(user)),
            SDDL_REVISION_1,
            &raw mut security,
            None,
        )
        .map_err(|e| io_error(&e))?;
        Local(security.0)
    };
    let attributes = SECURITY_ATTRIBUTES {
        nLength: u32::try_from(size_of::<SECURITY_ATTRIBUTES>()).unwrap_or(0),
        lpSecurityDescriptor: security.0,
        bInheritHandle: false.into(),
    };
    let mut mode = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED;
    if first {
        mode |= FILE_FLAG_FIRST_PIPE_INSTANCE;
    }
    // SAFETY: `name` and `attributes` (with the descriptor it points to) live for the call.
    let handle = unsafe {
        CreateNamedPipeW(
            name,
            mode,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            PIPE_UNLIMITED_INSTANCES,
            BUFFER,
            BUFFER,
            0,
            Some(&raw const attributes),
        )
    };
    if handle.is_invalid() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a new handle, ours alone.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle.0) })
}

/// What a listener and its `Stopper` share.
#[derive(Debug)]
struct Listening {
    name: HSTRING,
    user: String,
    /// The instance the next client gets. There is one from `bind` on, so a client that comes
    /// between two `accept`s finds it, and the name is never free for somebody else to take.
    ///
    /// `accept` holds the lock for as long as it has an instance a client could open, its wait
    /// included, so whoever gets the lock after `stop` is set knows that this is the last one (#155).
    waiting: Mutex<Option<OwnedHandle>>,
    stop: OwnedHandle,
}

/// A listening pipe.
#[derive(Debug)]
pub struct PipeListener(Arc<Listening>);

/// Ends a listener from another thread.
#[derive(Debug, Clone)]
pub struct Stopper(Arc<Listening>);

impl Stopper {
    /// No client connects once this is back, and `incoming` ends. Open connections go on.
    pub fn stop(&self) {
        // Ends the wait of an `accept`, which then lets the lock go; no later one gets past it.
        set(&self.0.stop);
        drop(
            self.0
                .waiting
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take(),
        );
    }
}

impl PipeListener {
    /// Makes the pipe `path` (`\\.\pipe\...`), for us alone. Fails when the name is taken, by us or
    /// by anybody else.
    pub fn bind(path: impl AsRef<Path>) -> io::Result<PipeListener> {
        let name = pipe_name(path.as_ref())?;
        let user = our_user()?;
        let first = instance(&name, &user, true)?;
        Ok(PipeListener(Arc::new(Listening {
            name,
            user,
            waiting: Mutex::new(Some(first)),
            stop: event()?,
        })))
    }

    pub fn stopper(&self) -> Stopper {
        Stopper(Arc::clone(&self.0))
    }

    /// Has it been stopped?
    fn stopped(&self) -> bool {
        // SAFETY: a live event; no waiting.
        unsafe { WaitForMultipleObjects(&[raw(&self.0.stop)], false, 0) == WAIT_OBJECT_0 }
    }

    /// Waits for the next client. Gives its connection and process id (0 when it has gone already).
    pub fn accept(&self) -> io::Result<(PipeStream, u32)> {
        let ended = || io::Error::new(io::ErrorKind::NotConnected, "the pipe is not served");
        // Before `pipe`, so that an instance nobody gets is closed before `stop` has the lock.
        let mut waiting = self
            .0
            .waiting
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if self.stopped() {
            return Err(ended());
        }
        let pipe = match waiting.take() {
            Some(pipe) => pipe,
            None => instance(&self.0.name, &self.0.user, false)?,
        };
        let connected = overlapped(&pipe, &self.0.stop, INFINITE, |h, call| {
            // SAFETY: a listening instance of ours; `overlapped` keeps `call` until the end.
            unsafe { ConnectNamedPipe(h, Some(call)) }
        });
        match connected {
            Ok(Some(_)) => {}
            Ok(None) => return Err(ended()),
            // It was there before we asked, or has even gone again: what it sent can still be read,
            // and then the end, as with a socket.
            Err(e) if raw_is(&e, ERROR_PIPE_CONNECTED.0) || raw_is(&e, ERROR_NO_DATA.0) => {}
            Err(e) => return Err(e),
        }
        // A client and `stop` in the same moment: the wait tells of the client alone.
        if self.stopped() {
            return Err(ended());
        }
        // The next client's instance, before this one is dealt with. When it cannot be made the next
        // `accept` tries again, and says why.
        *waiting = instance(&self.0.name, &self.0.user, false).ok();
        drop(waiting);
        let stream = PipeStream::new(pipe)?;
        let pid = stream.client_pid().unwrap_or(0);
        Ok((stream, pid))
    }

    /// The connections as they come, until `Stopper::stop`.
    pub fn incoming(&self) -> impl Iterator<Item = io::Result<PipeStream>> + '_ {
        std::iter::from_fn(|| match self.accept() {
            Ok((stream, _)) => Some(Ok(stream)),
            Err(_) if self.stopped() => None,
            Err(e) => Some(Err(e)),
        })
    }
}

fn raw_is(e: &io::Error, code: u32) -> bool {
    e.raw_os_error().and_then(|c| u32::try_from(c).ok()) == Some(code)
}

#[derive(Debug)]
struct Shared {
    /// Gone once the stream is shut down. A call holds its own reference while it runs.
    pipe: Mutex<Option<Arc<OwnedHandle>>>,
    stop: OwnedHandle,
    /// The time a read or a write may take, in milliseconds. One for all clones, as a socket's is.
    read_within: AtomicU32,
    write_within: AtomicU32,
}

/// One end of a connection. A clone is the same connection.
#[derive(Debug, Clone)]
pub struct PipeStream(Arc<Shared>);

impl PipeStream {
    fn new(pipe: OwnedHandle) -> io::Result<PipeStream> {
        Ok(PipeStream(Arc::new(Shared {
            pipe: Mutex::new(Some(Arc::new(pipe))),
            stop: event()?,
            read_within: AtomicU32::new(INFINITE),
            write_within: AtomicU32::new(INFINITE),
        })))
    }

    /// Connects to the pipe `path`. Ask `owner` who made it before sending anything.
    pub fn connect(path: impl AsRef<Path>) -> io::Result<PipeStream> {
        let name = pipe_name(path.as_ref())?;
        let begun = Instant::now();
        loop {
            // SAFETY: `name` lives for the call; the handle returned is new and ours alone.
            let opened = unsafe {
                CreateFileW(
                    &name,
                    GENERIC_READ.0 | GENERIC_WRITE.0,
                    FILE_SHARE_NONE,
                    None,
                    OPEN_EXISTING,
                    FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                    None,
                )
                .map(|h| OwnedHandle::from_raw_handle(h.0))
            };
            match opened {
                Ok(pipe) => return PipeStream::new(pipe),
                Err(e)
                    if is(&e, ERROR_PIPE_BUSY.to_hresult())
                        && begun.elapsed() < CONNECT_PATIENCE =>
                {
                    // SAFETY: `name` lives for the call. Whatever it says, the next try tells.
                    let _free = unsafe { WaitNamedPipeW(&name, 200) };
                }
                Err(e) => return Err(io_error(&e)),
            }
        }
    }

    pub fn try_clone(&self) -> io::Result<PipeStream> {
        Ok(self.clone())
    }

    fn pipe(&self) -> Option<Arc<OwnedHandle>> {
        self.0
            .pipe
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Ends the connection, whatever its clones are doing. Never waits (see the module docs).
    pub fn shutdown(&self) {
        set(&self.0.stop);
        drop(
            self.0
                .pipe
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take(),
        );
    }

    /// The most a read waits (`None`: for ever). Then it fails with `TimedOut`.
    pub fn set_read_timeout(&self, within: Option<Duration>) -> io::Result<()> {
        self.0
            .read_within
            .store(milliseconds(within), Ordering::SeqCst);
        Ok(())
    }

    /// The most a write waits (`None`: for ever). Then it fails with `TimedOut`.
    pub fn set_write_timeout(&self, within: Option<Duration>) -> io::Result<()> {
        self.0
            .write_within
            .store(milliseconds(within), Ordering::SeqCst);
        Ok(())
    }

    /// The process id of the client, for a server's end. `None` when it has gone.
    pub fn client_pid(&self) -> Option<u32> {
        let pipe = self.pipe()?;
        let mut pid = 0_u32;
        // SAFETY: a live handle of ours, and a place for the id.
        unsafe { GetNamedPipeClientProcessId(raw(&pipe), &raw mut pid) }.ok()?;
        (pid != 0).then_some(pid)
    }

    /// The user who owns the pipe, as a SID string: for a client, who serves it; for a server, the
    /// one account its DACL lets in (`bind`).
    pub fn owner(&self) -> io::Result<String> {
        let pipe = self.pipe().ok_or(io::ErrorKind::NotConnected)?;
        let mut owner = PSID::default();
        let mut security = PSECURITY_DESCRIPTOR::default();
        // SAFETY: a live handle and places for the two results. `owner` points into `security`,
        // which is freed after it is read.
        unsafe {
            GetSecurityInfo(
                raw(&pipe),
                SE_KERNEL_OBJECT,
                OWNER_SECURITY_INFORMATION,
                Some(&raw mut owner),
                None,
                None,
                None,
                Some(&raw mut security),
            )
            .ok()
            .map_err(|e| io_error(&e))?;
            let _memory = Local(security.0);
            sid_text(owner)
        }
    }
}

/// `within` in whole milliseconds, never rounded down to less than was asked.
fn milliseconds(within: Option<Duration>) -> u32 {
    within.map_or(INFINITE, |d| {
        u32::try_from(d.as_nanos().div_ceil(1_000_000))
            .map_or(INFINITE - 1, |ms| ms.min(INFINITE - 1))
    })
}

impl Read for &PipeStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let most = buf.len().min(CHUNK);
        let Some(buf) = buf.get_mut(..most).filter(|b| !b.is_empty()) else {
            return Ok(0);
        };
        loop {
            let Some(pipe) = self.pipe() else {
                return Ok(0);
            };
            let within = self.0.read_within.load(Ordering::SeqCst);
            let moved = overlapped(&pipe, &self.0.stop, within, |h, call| {
                // SAFETY: `buf` and `call` live until `overlapped` returns, when the read has ended.
                unsafe { ReadFile(h, Some(&mut *buf), None, Some(call)) }
            });
            match moved {
                // The peer wrote nothing at all, on purpose: not the end.
                Ok(Some(0)) => {}
                Ok(Some(n)) => return Ok(n),
                Ok(None) => return Ok(0),
                Err(e) if e.kind() == io::ErrorKind::BrokenPipe => return Ok(0),
                Err(e) => return Err(e),
            }
        }
    }
}

impl Write for &PipeStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let Some(buf) = buf.get(..buf.len().min(CHUNK)).filter(|b| !b.is_empty()) else {
            return Ok(0);
        };
        let pipe = self.pipe().ok_or(io::ErrorKind::BrokenPipe)?;
        let within = self.0.write_within.load(Ordering::SeqCst);
        overlapped(&pipe, &self.0.stop, within, |h, call| {
            // SAFETY: `buf` and `call` live until `overlapped` returns, when the write has ended.
            unsafe { WriteFile(h, Some(buf), None, Some(call)) }
        })?
        .ok_or_else(|| io::ErrorKind::BrokenPipe.into())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Read for PipeStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        (&*self).read(buf)
    }
}

impl Write for PipeStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        (&*self).write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// A pipe path nobody else uses (tests, here and in the crates that talk over pipes).
pub fn unique_path(label: &str) -> PathBuf {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    PathBuf::from(format!(
        "{PREFIX}emblem-test-{}-{}-{label}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead as _, BufReader};
    use std::sync::mpsc;
    use std::thread;

    use windows::Win32::Security::Authorization::ConvertSecurityDescriptorToStringSecurityDescriptorW;
    use windows::Win32::Security::{DACL_SECURITY_INFORMATION, LABEL_SECURITY_INFORMATION};

    fn pair(label: &str) -> (PipeListener, PipeStream, PipeStream) {
        let path = unique_path(label);
        let listener = PipeListener::bind(&path).unwrap();
        let client = PipeStream::connect(&path).unwrap();
        let (server, pid) = listener.accept().unwrap();
        assert_eq!(pid, std::process::id());
        (listener, server, client)
    }

    fn within(limit: Duration, what: impl FnOnce() + Send + 'static) {
        let (done, end) = mpsc::channel();
        thread::spawn(move || {
            what();
            done.send(()).unwrap();
        });
        end.recv_timeout(limit).unwrap();
    }

    /// A write goes through while a read of the same connection waits: a synchronous handle would
    /// hang here.
    #[test]
    fn a_write_does_not_wait_for_a_read() {
        within(Duration::from_secs(10), || {
            let (_l, server, client) = pair("both-ways");
            let reader = server.clone();
            let reading = thread::spawn(move || {
                let mut line = String::new();
                BufReader::new(reader).read_line(&mut line).unwrap();
                line
            });
            thread::sleep(Duration::from_millis(50));
            (&server).write_all(b"hello\n").unwrap();
            let mut line = String::new();
            BufReader::new(client.clone()).read_line(&mut line).unwrap();
            assert_eq!(line, "hello\n");
            (&client).write_all(b"back\n").unwrap();
            assert_eq!(reading.join().unwrap(), "back\n");
        });
    }

    /// Once `stop` is back, nobody connects, wherever the accepting thread was (#155): before its wait,
    /// in it, or at a client that came in the same moment.
    #[test]
    fn nobody_connects_once_stop_is_back() {
        within(Duration::from_secs(60), || {
            for round in 0..500_u32 {
                let path = unique_path("stop");
                let listener = PipeListener::bind(&path).unwrap();
                let stopper = listener.stopper();
                let (started, start) = mpsc::channel();
                let serving = thread::spawn(move || {
                    started.send(()).unwrap();
                    listener.incoming().filter_map(Result::ok).count()
                });
                start.recv().unwrap();
                if round % 2 == 0 {
                    // The thread is back from one client, and on its way to the next wait.
                    drop(PipeStream::connect(&path).unwrap());
                }
                stopper.stop();
                assert!(PipeStream::connect(&path).is_err(), "round {round}");
                serving.join().unwrap();
            }
        });
    }

    /// The pipe is ours, and its DACL has one entry: us. As Windows gives it back, not as we wrote it.
    #[test]
    fn only_the_user_running_us_may_open_it() {
        let (_l, server, client) = pair("dacl");
        let us = our_user().unwrap();
        assert!(us.starts_with("S-1-"), "{us}");
        assert_eq!(server.owner().unwrap(), us);
        assert_eq!(client.owner().unwrap(), us);
        let text = |what| {
            let mut security = PSECURITY_DESCRIPTOR::default();
            let mut text = PWSTR::null();
            // SAFETY: a live handle and places for the results, both freed after the text is copied.
            unsafe {
                GetSecurityInfo(
                    raw(&server.pipe().unwrap()),
                    SE_KERNEL_OBJECT,
                    what,
                    None,
                    None,
                    None,
                    None,
                    Some(&raw mut security),
                )
                .ok()
                .unwrap();
                let _memory = Local(security.0);
                ConvertSecurityDescriptorToStringSecurityDescriptorW(
                    security,
                    SDDL_REVISION_1,
                    what,
                    &raw mut text,
                    None,
                )
                .unwrap();
                let _text = Local(text.0.cast());
                text.to_string().unwrap()
            }
        };
        let dacl = text(DACL_SECURITY_INFORMATION);
        assert!(dacl.starts_with("D:P(A;;"), "{dacl}");
        assert_eq!(dacl.matches('(').count(), 1, "{dacl}");
        // The built-in Administrator (some CI machines) is written `LA`, any other user as the SID.
        assert!(
            dacl.ends_with(&format!(";;;{us})"))
                || (us.ends_with("-500") && dacl.ends_with(";;;LA)")),
            "{dacl}"
        );
        let label = text(LABEL_SECURITY_INFORMATION);
        assert!(
            label.contains("(ML;;") && label.contains(";;;ME)"),
            "{label}"
        );
        for right in ["NW", "NR", "NX"] {
            assert!(label.contains(right), "{label}");
        }
    }

    #[test]
    fn a_taken_name_and_a_path_that_is_no_pipe_are_refused() {
        let path = unique_path("taken");
        let _first = PipeListener::bind(&path).unwrap();
        assert!(PipeListener::bind(&path).is_err());
        for bad in [r"C:\Windows\win.ini", r"\\.\pipe\", "", r"\\server\pipe\x"] {
            let e = PipeStream::connect(bad).unwrap_err();
            assert_eq!(e.kind(), io::ErrorKind::InvalidInput, "{bad}");
        }
        let nobody = PipeStream::connect(unique_path("nobody")).unwrap_err();
        assert_eq!(nobody.kind(), io::ErrorKind::NotFound);
    }

    /// What was written before the end is still read, then the end: the last answer of a connection
    /// the server closes.
    #[test]
    fn what_was_written_before_the_shutdown_is_still_read() {
        within(Duration::from_secs(10), || {
            let (_l, server, client) = pair("last-words");
            let waiting = server.clone();
            let reading = thread::spawn(move || (&waiting).read(&mut [0; 8]).unwrap());
            (&server).write_all(b"busy\n").unwrap();
            server.shutdown();
            // Our own waiting read ended, and nothing more can be written.
            assert_eq!(reading.join().unwrap(), 0);
            let e = (&server).write_all(b"x").unwrap_err();
            assert_eq!(e.kind(), io::ErrorKind::BrokenPipe);
            thread::sleep(Duration::from_millis(50));
            let mut all = String::new();
            (&client).read_to_string(&mut all).unwrap();
            assert_eq!(all, "busy\n");
            assert!((&client).write_all(b"x").is_err());
        });
    }

    #[test]
    fn a_read_and_a_write_end_at_their_time() {
        within(Duration::from_secs(20), || {
            let (_l, server, client) = pair("time");
            client
                .set_read_timeout(Some(Duration::from_millis(80)))
                .unwrap();
            let begun = Instant::now();
            let e = client.clone().read(&mut [0; 8]).unwrap_err();
            assert_eq!(e.kind(), io::ErrorKind::TimedOut);
            assert!(begun.elapsed() >= Duration::from_millis(75));
            // Nobody reads the server's answers: the buffer fills, then a write waits.
            server
                .set_write_timeout(Some(Duration::from_millis(80)))
                .unwrap();
            let e = (&server).write_all(&vec![0; 1 << 20]).unwrap_err();
            assert_eq!(e.kind(), io::ErrorKind::TimedOut);
            // A read that timed out took nothing with it.
            server.set_write_timeout(None).unwrap();
            assert!((&client).read(&mut [0; 8]).unwrap() > 0);
        });
    }

    #[test]
    fn a_stopped_listener_ends_and_lets_nobody_in() {
        within(Duration::from_secs(10), || {
            let path = unique_path("stop");
            let listener = PipeListener::bind(&path).unwrap();
            let stopper = listener.stopper();
            let serving = thread::spawn(move || listener.incoming().count());
            let open = PipeStream::connect(&path).unwrap();
            thread::sleep(Duration::from_millis(50));
            stopper.stop();
            assert_eq!(serving.join().unwrap(), 1);
            assert!(PipeStream::connect(&path).is_err());
            drop(open);
        });
    }

    /// A client that sends and closes before the server looks is heard all the same.
    #[test]
    fn a_client_that_has_gone_is_still_heard() {
        within(Duration::from_secs(10), || {
            let path = unique_path("gone");
            let listener = PipeListener::bind(&path).unwrap();
            for said in ["", "last words"] {
                let mut client = PipeStream::connect(&path).unwrap();
                client.write_all(said.as_bytes()).unwrap();
                drop(client);
                thread::sleep(Duration::from_millis(30));
                let (mut server, _) = listener.accept().unwrap();
                let mut all = String::new();
                server.read_to_string(&mut all).unwrap();
                assert_eq!(all, said);
            }
        });
    }

    /// Many clients at once: each gets in, though only one instance waits at a time.
    #[test]
    fn clients_that_come_together_all_get_in() {
        within(Duration::from_secs(20), || {
            let path = unique_path("many");
            let listener = PipeListener::bind(&path).unwrap();
            thread::spawn(move || {
                for stream in listener.incoming() {
                    let mut stream = stream.unwrap();
                    thread::spawn(move || {
                        let mut byte = [0; 1];
                        stream.read_exact(&mut byte).unwrap();
                        stream.write_all(&byte).unwrap();
                    });
                }
            });
            let clients: Vec<_> = (0_u8..40)
                .map(|n| {
                    let path = path.clone();
                    thread::spawn(move || {
                        let mut c = PipeStream::connect(&path).unwrap();
                        c.write_all(&[n]).unwrap();
                        let mut back = [0; 1];
                        c.read_exact(&mut back).unwrap();
                        assert_eq!(back, [n]);
                    })
                })
                .collect();
            for c in clients {
                c.join().unwrap();
            }
        });
    }
}
