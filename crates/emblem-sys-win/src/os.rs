//! Running Windows version via `ntdll.dll::RtlGetVersion` (unaffected by compatibility shims), and
//! the one accessibility setting the app reads (`reduce_motion`, mirrors `emblem-sys-mac::os`).

#![allow(unsafe_code)]

use emblem_domain::update::OsVersion;
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::SystemInformation::OSVERSIONINFOW;
use windows::Win32::UI::WindowsAndMessaging::{
    SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
};
use windows::core::BOOL;
use windows::core::{PCSTR, w};

type RtlGetVersionFn = unsafe extern "system" fn(*mut OSVERSIONINFOW) -> i32;

/// Does the person ask for less motion? Windows' "Animation effects" switch (Settings >
/// Accessibility > Visual effects; also "Animate controls and elements inside windows" in the
/// classic Performance Options) turned off, read as `SPI_GETCLIENTAREAANIMATION` on every call so
/// a change applies without a restart. Then the Welcome animation and the Space-switch animation
/// do not play. If the setting cannot be read, motion is not reduced (Windows' own default).
pub fn reduce_motion() -> bool {
    let mut animations_on = BOOL(1);
    // SAFETY: `SPI_GETCLIENTAREAANIMATION` writes exactly one `BOOL` through `pvParam`, which
    // points at the live local `animations_on`; `uiParam` is 0 and nothing is written back
    // to the profile (no update flags).
    let read = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some(std::ptr::from_mut(&mut animations_on).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    motion_reduced(read.is_ok(), animations_on.as_bool())
}

/// Less motion only when the setting was read and says animations are off.
fn motion_reduced(read_ok: bool, animations_on: bool) -> bool {
    read_ok && !animations_on
}

/// The running Windows version (`10.0.26300` on Windows 11 24H2+), or `None` if unavailable.
pub fn os_version() -> Option<OsVersion> {
    // SAFETY: `ntdll.dll` is always loaded in every Win32 process; `w!("ntdll.dll")` is NUL-terminated.
    let module = unsafe { GetModuleHandleW(w!("ntdll.dll")) }.ok()?;
    // SAFETY: `"RtlGetVersion\0"` is a valid NUL-terminated ASCII symbol name in `ntdll.dll`.
    let proc = unsafe { GetProcAddress(module, PCSTR(c"RtlGetVersion".as_ptr().cast::<u8>())) }?;
    // SAFETY: `RtlGetVersion` in `ntdll.dll` has the exact signature
    // `NTSTATUS WINAPI RtlGetVersion(PRTL_OSVERSIONINFOW)` matching `RtlGetVersionFn`.
    let rtl_get_version: RtlGetVersionFn = unsafe { std::mem::transmute(proc) };

    let size = u32::try_from(std::mem::size_of::<OSVERSIONINFOW>()).ok()?;
    let mut info = OSVERSIONINFOW {
        dwOSVersionInfoSize: size,
        ..OSVERSIONINFOW::default()
    };
    // SAFETY: `info` has `dwOSVersionInfoSize` set to its exact byte size.
    let status = unsafe { rtl_get_version(&mut info) };
    if status != 0 {
        return None;
    }
    Some(OsVersion {
        major: info.dwMajorVersion,
        minor: info.dwMinorVersion,
        patch: info.dwBuildNumber,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn motion_is_reduced_only_when_animations_are_read_as_off() {
        assert!(motion_reduced(true, false));
        assert!(!motion_reduced(true, true));
        // An unreadable setting keeps Windows' default: animations play.
        assert!(!motion_reduced(false, false));
        assert!(!motion_reduced(false, true));
    }

    #[test]
    fn reduce_motion_is_read_without_a_crash_and_is_stable() {
        let first = reduce_motion();
        assert_eq!(reduce_motion(), first);
    }

    /// Manual check against the live setting: toggle "Animation effects" (Settings >
    /// Accessibility > Visual effects), then run with `EMBLEM_EXPECT_REDUCE_MOTION=1` (off) or
    /// `=0` (on): `cargo test -p emblem-sys-win os::tests::follows -- --ignored`.
    #[test]
    #[ignore = "manual: needs the live setting and EMBLEM_EXPECT_REDUCE_MOTION"]
    fn follows_the_animation_effects_setting() {
        let expected = std::env::var("EMBLEM_EXPECT_REDUCE_MOTION").unwrap();
        assert_eq!(reduce_motion(), expected == "1");
    }

    #[test]
    fn running_windows_version_is_known_and_at_least_10() {
        let v = os_version().unwrap();
        assert!(v.major >= 10, "{v}");
        assert!(v.patch > 0, "{v}");
    }
}
