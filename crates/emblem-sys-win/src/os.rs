//! Running Windows version via `ntdll.dll::RtlGetVersion` (unaffected by compatibility shims).

#![allow(unsafe_code)]

use emblem_domain::update::OsVersion;
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::SystemInformation::OSVERSIONINFOW;
use windows::core::{PCSTR, w};

type RtlGetVersionFn = unsafe extern "system" fn(*mut OSVERSIONINFOW) -> i32;

/// Does the person ask for less motion? Always `false` until W4 reads Windows' "Show animations"
/// setting (`SPI_GETCLIENTAREAANIMATION`): the Welcome page then plays its one 1.5 s animation.
pub fn reduce_motion() -> bool {
    false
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
    fn running_windows_version_is_known_and_at_least_10() {
        let v = os_version().unwrap();
        assert!(v.major >= 10, "{v}");
        assert!(v.patch > 0, "{v}");
    }
}
