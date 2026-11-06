//! Process memory and the WebKit helper processes (Task 19's memory numbers).
//!
//! - [`footprint_bytes`]: `proc_pid_rusage(RUSAGE_INFO_V4)` → `ri_phys_footprint`, the number
//!   Activity Monitor's "Memory" column and `footprint(1)` show.
//! - [`responsible_children`]: every pid whose *responsible* process is the given one. WebKit's
//!   helpers (WebContent, GPU, Networking) are XPC services launched by `launchd`, so they are not
//!   our children in the BSD sense; macOS records the app that is responsible for them instead.
//!   The lookup, `responsibility_get_pid_responsible_for_pid`, is a private libsystem symbol, so
//!   it is found with `dlsym` and checked for null; when it is absent the answer is
//!   `SysError::Unsupported`.
//! - [`process_name`]: `proc_name` (Task 19 keeps `com.apple.WebKit.WebContent`).
//!
//! A process launched from a shell is responsible to the app that owns the shell (Terminal, an
//! IDE), and so are its children. Ask [`responsible_pid`] of our own pid first when the app may
//! have been started that way.

#![allow(unsafe_code)]

use std::ffi::{c_int, c_void};
use std::sync::OnceLock;

use crate::SysError;

/// `pid_t responsibility_get_pid_responsible_for_pid(pid_t)` (libsystem, private).
type ResponsibleFor = unsafe extern "C" fn(libc::pid_t) -> libc::pid_t;

/// The process's physical footprint in bytes (`ri_phys_footprint`).
pub fn footprint_bytes(pid: i32) -> Result<u64, SysError> {
    // SAFETY: `rusage_info_v4` is a plain C struct of integers; all-zero bytes are a valid value.
    let mut info: libc::rusage_info_v4 = unsafe { std::mem::zeroed() };
    let buffer = std::ptr::from_mut(&mut info).cast::<libc::rusage_info_t>();
    // SAFETY: RUSAGE_INFO_V4 tells the kernel to write exactly one `rusage_info_v4` to `buffer`,
    // which points at `info`, live and writable for the whole call. (libc types the argument as
    // `*mut rusage_info_t`; the C prototype takes a `rusage_info_t`, a `void *`.)
    let status = unsafe { libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V4, buffer) };
    if status != 0 {
        return Err(SysError::last_os("proc_pid_rusage"));
    }
    Ok(info.ri_phys_footprint)
}

/// The process's short name (`proc_name`), or `None` when there is no such process or it is not
/// ours to look at.
pub fn process_name(pid: i32) -> Option<String> {
    let mut buffer = [0_u8; 256];
    let size = u32::try_from(buffer.len()).ok()?;
    // SAFETY: `buffer` is live and writable for `size` bytes; proc_name writes at most that many
    // and returns how many it wrote.
    let written = unsafe { libc::proc_name(pid, buffer.as_mut_ptr().cast::<c_void>(), size) };
    let written = usize::try_from(written).ok().filter(|n| *n > 0)?;
    let name = buffer.get(..written)?;
    Some(String::from_utf8_lossy(name).into_owned())
}

/// The pid macOS holds responsible for `pid` (itself, for an app started from Finder).
pub fn responsible_pid(pid: i32) -> Result<i32, SysError> {
    let lookup = responsible_for().ok_or(SysError::Unsupported)?;
    // SAFETY: `lookup` is the libsystem function with the `ResponsibleFor` prototype (see
    // `responsible_for`); it takes any pid and returns -1 for one it cannot answer.
    let responsible = unsafe { lookup(pid) };
    if responsible < 0 {
        return Err(SysError::last_os(
            "responsibility_get_pid_responsible_for_pid",
        ));
    }
    Ok(responsible)
}

/// Every running process, other than `pid` itself, that macOS holds `pid` responsible for.
pub fn responsible_children(pid: i32) -> Result<Vec<i32>, SysError> {
    let lookup = responsible_for().ok_or(SysError::Unsupported)?;
    Ok(all_pids()?
        .into_iter()
        .filter(|p| *p != pid && *p > 0)
        // SAFETY: as in `responsible_pid`: the checked libsystem function, any pid is accepted.
        .filter(|p| unsafe { lookup(*p) } == pid)
        .collect())
}

/// The responsibility lookup, found once with `dlsym`; `None` when the symbol is absent.
fn responsible_for() -> Option<ResponsibleFor> {
    static LOOKUP: OnceLock<Option<ResponsibleFor>> = OnceLock::new();
    *LOOKUP.get_or_init(|| {
        // SAFETY: RTLD_DEFAULT searches the loaded images; the name is a NUL-terminated literal.
        let symbol = unsafe {
            libc::dlsym(
                libc::RTLD_DEFAULT,
                c"responsibility_get_pid_responsible_for_pid".as_ptr(),
            )
        };
        if symbol.is_null() {
            return None;
        }
        // SAFETY: the symbol is non-null and is the libsystem function
        // `pid_t responsibility_get_pid_responsible_for_pid(pid_t)`, whose C prototype is exactly
        // `ResponsibleFor`; a data pointer and a function pointer have the same size here.
        Some(unsafe { std::mem::transmute::<*mut c_void, ResponsibleFor>(symbol) })
    })
}

/// Every pid on the system (`proc_listallpids`).
fn all_pids() -> Result<Vec<i32>, SysError> {
    // SAFETY: a null buffer of size 0 asks only for the number of pids; nothing is written.
    let estimate = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    let estimate = usize::try_from(estimate).map_err(|_| SysError::last_os("proc_listallpids"))?;
    // Processes start between the two calls: leave room.
    let mut pids: Vec<libc::pid_t> = vec![0; estimate + 64];
    let bytes = c_int::try_from(std::mem::size_of_val(pids.as_slice()))
        .map_err(|_| SysError::Unsupported)?;
    // SAFETY: `pids` is live and writable for `bytes` bytes; proc_listallpids writes at most that
    // many and returns how many pids it wrote.
    let count = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast::<c_void>(), bytes) };
    let count = usize::try_from(count).map_err(|_| SysError::last_os("proc_listallpids"))?;
    pids.truncate(count);
    Ok(pids)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn self_pid() -> i32 {
        i32::try_from(std::process::id()).unwrap()
    }

    #[test]
    fn footprint_of_self_is_nonzero() {
        let bytes = footprint_bytes(self_pid()).unwrap();
        assert!(bytes > 1024 * 1024, "footprint {bytes} B");
    }

    #[test]
    fn footprint_of_a_missing_process_is_an_error() {
        assert!(footprint_bytes(i32::MAX).is_err());
    }

    #[test]
    fn process_name_of_self() {
        let name = process_name(self_pid()).unwrap();
        assert!(name.starts_with("emblem_sys_mac"), "name {name}");
    }

    #[test]
    fn responsible_children_includes_spawned_child() {
        let mut child = std::process::Command::new("/bin/sleep")
            .arg("5")
            .spawn()
            .unwrap();
        let child_pid = i32::try_from(child.id()).unwrap();
        // A process launched from a shell is "responsible" to the app that owns the shell
        // (Terminal, an IDE), not to itself; the child inherits the same responsible pid.
        let found = responsible_pid(self_pid()).and_then(responsible_children);
        child.kill().unwrap();
        child.wait().unwrap();
        match found {
            Err(SysError::Unsupported) => eprintln!("responsibility SPI absent: skipped"),
            Err(other) => panic!("unexpected error {other}"),
            Ok(children) => assert!(
                children.contains(&child_pid),
                "child {child_pid} not in {children:?}"
            ),
        }
    }
}
