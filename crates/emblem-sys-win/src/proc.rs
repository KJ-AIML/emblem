//! Process memory, CPU time, and descendant processes on Windows (P7 W2, ADR-007).
//!
//! Mirrors `emblem-sys-mac::proc` so Windows measurements and cross-platform tests share one API:
//! - [`footprint_bytes`]: `GetProcessMemoryInfo` with `PROCESS_MEMORY_COUNTERS_EX2` ->
//!   `PrivateWorkingSetSize` (Task Manager's "Memory (active private working set)"), falling back
//!   to `PrivateUsage` when `PrivateWorkingSetSize` is unavailable.
//! - [`private_commit_bytes`]: `PrivateUsage` (committed private bytes).
//! - [`cpu_time_ns`]: `GetProcessTimes` -> `(kernel + user)` converted from 100 ns FILETIME ticks
//!   to nanoseconds.
//! - [`process_name`]: `QueryFullProcessImageNameW` -> short executable filename (e.g.
//!   `"msedgewebview2.exe"`, `"emblem.exe"`).
//! - [`children`] (and alias [`responsible_children`]): recursive descendant PIDs via
//!   `CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)` with a creation-time check (`child_created
//!   >= parent_created`) so Windows PID reuse never attributes an older unrelated process to us.

#![allow(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::Path;

use windows::Win32::Foundation::{CloseHandle, FILETIME, HANDLE};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::ProcessStatus::{
    GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX2,
};
use windows::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW,
};
use windows::core::PWSTR;

use crate::SysError;

/// RAII wrapper that closes an owned Win32 kernel `HANDLE` on drop.
struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        // SAFETY: `OwnedHandle` exclusively owns a valid non-null kernel handle.
        let _closed = unsafe { CloseHandle(self.0) };
    }
}

fn open_query(pid: i32) -> Result<OwnedHandle, SysError> {
    let raw_pid = u32::try_from(pid).map_err(|_| SysError::Os {
        call: "OpenProcess",
        errno: 87, // ERROR_INVALID_PARAMETER
    })?;
    if raw_pid == 0 {
        return Err(SysError::Os {
            call: "OpenProcess",
            errno: 87,
        });
    }
    // SAFETY: requests read-only `PROCESS_QUERY_LIMITED_INFORMATION` for `raw_pid`.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, raw_pid) }
        .map_err(|_| SysError::last_os("OpenProcess"))?;
    Ok(OwnedHandle(handle))
}

fn memory_counters(pid: i32) -> Result<PROCESS_MEMORY_COUNTERS_EX2, SysError> {
    let handle = open_query(pid)?;
    let mut counters = PROCESS_MEMORY_COUNTERS_EX2::default();
    let cb = u32::try_from(std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX2>())
        .map_err(|_| SysError::Unsupported)?;
    counters.cb = cb;
    let ptr = std::ptr::from_mut(&mut counters).cast::<PROCESS_MEMORY_COUNTERS>();
    // SAFETY: `PROCESS_MEMORY_COUNTERS_EX2` begins with the exact `PROCESS_MEMORY_COUNTERS` layout
    // and `cb` is set to its exact byte size as documented by `GetProcessMemoryInfo`.
    unsafe { GetProcessMemoryInfo(handle.0, ptr, cb) }
        .map_err(|_| SysError::last_os("GetProcessMemoryInfo"))?;
    Ok(counters)
}

/// The process's active private working set in bytes (`PrivateWorkingSetSize`), matching Task
/// Manager's Memory column. Falls back to `PrivateUsage` when `PrivateWorkingSetSize` is 0.
pub fn footprint_bytes(pid: i32) -> Result<u64, SysError> {
    let counters = memory_counters(pid)?;
    let bytes = if counters.PrivateWorkingSetSize > 0 {
        counters.PrivateWorkingSetSize
    } else {
        counters.PrivateUsage
    };
    u64::try_from(bytes).map_err(|_| SysError::Unsupported)
}

/// The process's private committed bytes (`PrivateUsage`).
pub fn private_commit_bytes(pid: i32) -> Result<u64, SysError> {
    let counters = memory_counters(pid)?;
    u64::try_from(counters.PrivateUsage).map_err(|_| SysError::Unsupported)
}

/// Converts a Win32 `FILETIME` (100-nanosecond intervals) to a `u64` tick count.
fn filetime_to_u64(ft: FILETIME) -> u64 {
    (u64::from(ft.dwHighDateTime) << 32) | u64::from(ft.dwLowDateTime)
}

/// Converts `FILETIME` 100-nanosecond ticks to nanoseconds (saturating).
fn ticks_100ns_to_ns(ticks: u64) -> u64 {
    ticks.saturating_mul(100)
}

/// Creation timestamp of `pid` in 100-nanosecond FILETIME ticks, if readable.
fn creation_time_ticks(pid: i32) -> Option<u64> {
    let handle = open_query(pid).ok()?;
    let mut created = FILETIME::default();
    let mut exited = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    // SAFETY: `handle` has `PROCESS_QUERY_LIMITED_INFORMATION`; all 4 pointers are live stack vars.
    unsafe { GetProcessTimes(handle.0, &mut created, &mut exited, &mut kernel, &mut user) }.ok()?;
    Some(filetime_to_u64(created))
}

/// The CPU time the process has used so far, user and system together, in nanoseconds.
pub fn cpu_time_ns(pid: i32) -> Result<u64, SysError> {
    let handle = open_query(pid)?;
    let mut created = FILETIME::default();
    let mut exited = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    // SAFETY: `handle` has `PROCESS_QUERY_LIMITED_INFORMATION`; all 4 pointers are live stack vars.
    unsafe { GetProcessTimes(handle.0, &mut created, &mut exited, &mut kernel, &mut user) }
        .map_err(|_| SysError::last_os("GetProcessTimes"))?;
    let ticks = filetime_to_u64(kernel).saturating_add(filetime_to_u64(user));
    Ok(ticks_100ns_to_ns(ticks))
}

/// The process's short executable filename (e.g. `"msedgewebview2.exe"`), or `None` when the
/// process has exited or is not ours to inspect.
pub fn process_name(pid: i32) -> Option<String> {
    let full = full_name(pid)?;
    let short = Path::new(&full)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or(full);
    Some(short)
}

/// The path of the process's executable, or `None` as in [`process_name`].
pub fn image_path(pid: u32) -> Option<String> {
    full_name(i32::try_from(pid).ok()?)
}

fn full_name(pid: i32) -> Option<String> {
    let handle = open_query(pid).ok()?;
    let mut buf = [0_u16; 1024];
    let mut len = u32::try_from(buf.len()).ok()?;
    // SAFETY: `buf` is live and writable for `len` UTF-16 code units; `QueryFullProcessImageNameW`
    // writes at most `len` code units and updates `len` to the count written (excluding NUL).
    unsafe {
        QueryFullProcessImageNameW(
            handle.0,
            PROCESS_NAME_WIN32,
            PWSTR::from_raw(buf.as_mut_ptr()),
            &mut len,
        )
    }
    .ok()?;
    let written = usize::try_from(len).ok()?;
    Some(String::from_utf16_lossy(buf.get(..written)?))
}

/// Snapshot of `(pid, parent_pid)` pairs for every running process.
fn process_edges() -> Result<Vec<(u32, u32)>, SysError> {
    // SAFETY: takes a read-only process snapshot; wrapped immediately in `OwnedHandle`.
    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }
        .map_err(|_| SysError::last_os("CreateToolhelp32Snapshot"))?;
    let snap = OwnedHandle(snap);

    let mut entry = PROCESSENTRY32W {
        dwSize: u32::try_from(std::mem::size_of::<PROCESSENTRY32W>())
            .map_err(|_| SysError::Unsupported)?,
        ..PROCESSENTRY32W::default()
    };

    let mut edges = Vec::new();
    // SAFETY: `entry.dwSize` is set to `size_of::<PROCESSENTRY32W>()` as required by Win32.
    if unsafe { Process32FirstW(snap.0, &mut entry) }.is_ok() {
        loop {
            edges.push((entry.th32ProcessID, entry.th32ParentProcessID));
            // SAFETY: `snap.0` is live and `entry` has `dwSize` initialized.
            if unsafe { Process32NextW(snap.0, &mut entry) }.is_err() {
                break;
            }
        }
    }
    Ok(edges)
}

/// Pure tree walk over `(pid, parent_pid)` edges starting at `root`, rejecting edges where
/// `is_descendant(parent, child)` returns `false` (used for Windows PID-reuse filtering).
fn walk_descendants(
    root: u32,
    edges: &[(u32, u32)],
    mut is_descendant: impl FnMut(u32, u32) -> bool,
) -> Vec<u32> {
    let mut by_parent: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for &(child, parent) in edges {
        if child != 0 && child != parent {
            by_parent.entry(parent).or_default().push(child);
        }
    }
    let mut seen = BTreeSet::new();
    seen.insert(root);
    let mut queue = VecDeque::new();
    queue.push_back(root);
    let mut out = Vec::new();
    while let Some(parent) = queue.pop_front() {
        if let Some(kids) = by_parent.get(&parent) {
            for &kid in kids {
                if seen.contains(&kid) {
                    continue;
                }
                if is_descendant(parent, kid) {
                    seen.insert(kid);
                    out.push(kid);
                    queue.push_back(kid);
                }
            }
        }
    }
    out
}

/// Every running descendant process of `pid` (children, grandchildren, etc.), excluding `pid`
/// itself. Uses creation timestamps to guard against stale `th32ParentProcessID` links after
/// Windows PID reuse.
pub fn children(pid: i32) -> Result<Vec<i32>, SysError> {
    let root = u32::try_from(pid).map_err(|_| SysError::Os {
        call: "children",
        errno: 87,
    })?;
    let edges = process_edges()?;
    let mut created_cache: BTreeMap<u32, Option<u64>> = BTreeMap::new();
    let mut lookup_created = |p: u32| -> Option<u64> {
        *created_cache
            .entry(p)
            .or_insert_with(|| i32::try_from(p).ok().and_then(creation_time_ticks))
    };

    let descendants = walk_descendants(root, &edges, |parent, child| {
        match (lookup_created(parent), lookup_created(child)) {
            (Some(p_ts), Some(c_ts)) => c_ts >= p_ts,
            // If we cannot query one of the timestamps (e.g. process exited mid-walk or is an
            // elevated unrelated process), exclude it rather than misattributing memory.
            _ => false,
        }
    });

    Ok(descendants
        .into_iter()
        .filter_map(|p| i32::try_from(p).ok())
        .collect())
}

/// Cross-platform alias matching `emblem_sys_mac::proc::responsible_children`.
pub fn responsible_children(pid: i32) -> Result<Vec<i32>, SysError> {
    children(pid)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn self_pid() -> i32 {
        i32::try_from(std::process::id()).unwrap_or(0)
    }

    #[test]
    fn footprint_and_commit_of_self_are_nonzero() {
        let footprint = footprint_bytes(self_pid()).unwrap_or(0);
        let commit = private_commit_bytes(self_pid()).unwrap_or(0);
        assert!(footprint > 1024 * 1024, "footprint {footprint} B");
        assert!(commit > 1024 * 1024, "commit {commit} B");
    }

    #[test]
    fn footprint_of_missing_or_negative_process_is_error() {
        assert!(footprint_bytes(-1).is_err());
        assert!(footprint_bytes(0).is_err());
        assert!(footprint_bytes(i32::MAX).is_err());
    }

    #[test]
    fn cpu_time_of_self_grows_with_work() {
        let before = cpu_time_ns(self_pid()).unwrap_or(0);
        let start = std::time::Instant::now();
        let mut x = 0_u64;
        while start.elapsed() < std::time::Duration::from_millis(80) {
            x = std::hint::black_box(x.wrapping_mul(31).wrapping_add(7));
        }
        let after = cpu_time_ns(self_pid()).unwrap_or(0);
        let used = after.saturating_sub(before);
        // Windows process time quantum is ~15.6 ms; 80 ms of spinning should register >= 15 ms.
        assert!(
            (15_000_000..2_000_000_000).contains(&used),
            "used {used} ns (before={before}, after={after})"
        );
    }

    #[test]
    fn filetime_conversion_scales_by_100ns_and_saturates() {
        let ft = FILETIME {
            dwLowDateTime: 10_000_000,
            dwHighDateTime: 0,
        };
        assert_eq!(ticks_100ns_to_ns(filetime_to_u64(ft)), 1_000_000_000);
        assert_eq!(ticks_100ns_to_ns(u64::MAX), u64::MAX);
    }

    #[test]
    fn process_name_of_self_ends_with_exe() {
        let name = process_name(self_pid()).unwrap_or_default();
        assert!(
            name.to_ascii_lowercase().starts_with("emblem_sys_win")
                && name.to_ascii_lowercase().ends_with(".exe"),
            "unexpected name: {name}"
        );
    }

    #[test]
    fn walk_descendants_handles_trees_cycles_and_pid_reuse_filter() {
        // Tree: 10 -> 20 -> 30, 10 -> 40 (stale reused parent), cycle 30 -> 10.
        let edges = vec![(20, 10), (30, 20), (40, 10), (10, 30), (50, 99)];
        let got = walk_descendants(10, &edges, |_parent, child| child != 40);
        assert_eq!(got, vec![20, 30]);
    }

    #[test]
    fn children_includes_spawned_child_process() {
        // Spawn a benign short-lived Windows child (`cmd /C ping -n 6 127.0.0.1 >nul` or `timeout`
        // fails without console; `ping.exe -n 6 127.0.0.1` works headless everywhere on Windows).
        let Ok(mut child) = std::process::Command::new("ping.exe")
            .args(["-n", "6", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
        else {
            return;
        };
        let child_pid = i32::try_from(child.id()).unwrap_or(-1);
        let found = children(self_pid());
        let _killed = child.kill();
        let _waited = child.wait();
        assert!(found.is_ok(), "children() failed: {found:?}");
        if let Ok(kids) = found {
            assert!(
                kids.contains(&child_pid),
                "child {child_pid} not in {kids:?}"
            );
        }
    }
}
