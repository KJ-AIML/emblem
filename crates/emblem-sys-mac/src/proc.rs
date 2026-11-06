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
//! - [`cpu_time_ns`]: the user + system CPU time the process has used, in nanoseconds
//!   (`proc_pid_rusage` gives it in Mach absolute-time units, which are not nanoseconds on Apple
//!   silicon; `mach_timebase_info` converts them). Task 19 reads idle CPU as its delta over time.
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

/// `kern_return_t mach_timebase_info(mach_timebase_info_t)`'s struct: absolute time × numer /
/// denom = nanoseconds. (libc's own binding is deprecated in favour of the `mach2` crate.)
#[repr(C)]
#[derive(Debug, Default, Clone, Copy)]
struct Timebase {
    numer: u32,
    denom: u32,
}

// SAFETY: the libsystem prototype is `kern_return_t mach_timebase_info(mach_timebase_info_t
// info)`, where `mach_timebase_info_t` points at two `uint32_t`s (numer, denom): `Timebase` is
// that struct, `#[repr(C)]`, and `kern_return_t` is an `int`.
unsafe extern "C" {
    fn mach_timebase_info(info: *mut Timebase) -> c_int;
}

/// The process's `rusage_info_v4` (`proc_pid_rusage`).
fn rusage(pid: i32) -> Result<libc::rusage_info_v4, SysError> {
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
    Ok(info)
}

/// The process's physical footprint in bytes (`ri_phys_footprint`).
pub fn footprint_bytes(pid: i32) -> Result<u64, SysError> {
    Ok(rusage(pid)?.ri_phys_footprint)
}

/// The Mach timebase (`mach_timebase_info`), read once.
fn timebase() -> Result<Timebase, SysError> {
    static TIMEBASE: OnceLock<Option<Timebase>> = OnceLock::new();
    let found = *TIMEBASE.get_or_init(|| {
        let mut info = Timebase::default();
        // SAFETY: `info` is a live, writable `Timebase` (the C struct, see its declaration) for
        // the whole call; the function only writes the two fields.
        let status = unsafe { mach_timebase_info(&raw mut info) };
        (status == 0 && info.denom != 0).then_some(info)
    });
    found.ok_or(SysError::Os {
        call: "mach_timebase_info",
        errno: 0,
    })
}

/// `ticks` of Mach absolute time in nanoseconds under `base` (saturating).
fn ticks_to_ns(ticks: u64, base: Timebase) -> u64 {
    let ns = u128::from(ticks) * u128::from(base.numer) / u128::from(base.denom.max(1));
    u64::try_from(ns).unwrap_or(u64::MAX)
}

/// The CPU time the process has used so far, user and system together, in nanoseconds.
pub fn cpu_time_ns(pid: i32) -> Result<u64, SysError> {
    let info = rusage(pid)?;
    let ticks = info.ri_user_time.saturating_add(info.ri_system_time);
    Ok(ticks_to_ns(ticks, timebase()?))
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
    fn cpu_time_of_self_grows_with_work() {
        let before = cpu_time_ns(self_pid()).unwrap();
        // Burn some CPU: at least ~20 ms of it.
        let start = std::time::Instant::now();
        let mut x = 0_u64;
        while start.elapsed() < std::time::Duration::from_millis(50) {
            x = std::hint::black_box(x.wrapping_mul(31).wrapping_add(7));
        }
        let after = cpu_time_ns(self_pid()).unwrap();
        let used = after - before;
        // Nanoseconds, not ticks: 50 ms of wall time spinning is 20 ms to 1 s of CPU.
        assert!(
            (20_000_000..1_000_000_000).contains(&used),
            "used {used} ns"
        );
    }

    #[test]
    fn ticks_convert_by_the_timebase() {
        let apple_silicon = Timebase {
            numer: 125,
            denom: 3,
        };
        assert_eq!(ticks_to_ns(24_000_000, apple_silicon), 1_000_000_000);
        let intel = Timebase { numer: 1, denom: 1 };
        assert_eq!(ticks_to_ns(42, intel), 42);
        assert_eq!(ticks_to_ns(u64::MAX, apple_silicon), u64::MAX);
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
