//! The macOS this process runs on, for the updater's "needs macOS X" check (`min_os` in the feed),
//! and the one accessibility setting the app reads (`reduce_motion`).
//!
//! Read with `sysctlbyname("kern.osproductversion")`: the real product version (`27.2`), which a
//! binary built with this SDK gets as is. No file is read and no process is started.

#![allow(unsafe_code)]

use std::ffi::CString;

use emblem_domain::update::OsVersion;

/// Does the person ask for less motion (System Settings > Accessibility > Display > Reduce
/// motion)? The Welcome page's one animation does not play then (GPUI's `App::set_reduce_motion`).
pub fn reduce_motion() -> bool {
    objc2_app_kit::NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion()
}

/// The running macOS version, or `None` when the system does not say (it always does on macOS).
pub fn os_version() -> Option<OsVersion> {
    let name = CString::new("kern.osproductversion").ok()?;
    let mut buffer = [0_u8; 64];
    let mut len = buffer.len();
    // SAFETY: `name` is a NUL-terminated C string that lives for the call; `buffer` is writable for
    // `len` bytes and `len` is the in/out size the call expects; no new value is set (null, 0).
    let rc = unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            buffer.as_mut_ptr().cast::<libc::c_void>(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc != 0 {
        return None;
    }
    let text = buffer.get(..len)?;
    let text = std::str::from_utf8(text).ok()?;
    OsVersion::parse(text.trim_end_matches('\0').trim())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reduce_motion_is_read_without_a_crash() {
        // Whatever the machine says; the call itself must answer.
        let first = reduce_motion();
        assert_eq!(reduce_motion(), first);
    }

    #[test]
    fn the_running_macos_is_known_and_plausible() {
        let version = os_version().unwrap();
        // macOS 11 (2020) is the oldest that reports a major number this way.
        assert!(version.major >= 11, "{version}");
        assert!(version.major < 100, "{version}");
    }
}
