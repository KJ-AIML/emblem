//! Application-level Win32 helpers: bringing an already-running Emblem instance to the front
//! (`activate_pid`), opening external URLs (`open_external`, `open_https_url`), and shared types
//! matching `emblem-sys-mac::app`.

#![allow(unsafe_code)]

use emblem_domain::ExternalUrl;
use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, EnumWindows, GWL_EXSTYLE, GetWindowLongPtrW, GetWindowTextLengthW,
    GetWindowThreadProcessId, IsIconic, IsWindowVisible, SW_RESTORE, SW_SHOWNORMAL,
    SetForegroundWindow, ShowWindow, WS_EX_TOOLWINDOW,
};
use windows::core::{BOOL, HSTRING, w};

use crate::trampoline;

/// Bundle / app identifier constants (matching `emblem-sys-mac`).
pub const BUNDLE_ID: &str = "app.emblem.Emblem";
pub const BENCH_BUNDLE_ID: &str = "app.emblem.Emblem.bench";
pub const EXECUTABLE_NAME: &str = "emblem.exe";

/// Target state passed through `EnumWindows` to find the main window of `target_pid`.
struct FindWindowState {
    target_pid: u32,
    found: Option<HWND>,
}

// SAFETY: matches Win32 `WNDENUMPROC` (`extern "system"`) ABI; body starts with `trampoline::guard`.
unsafe extern "system" fn find_window_for_pid(hwnd: HWND, lparam: LPARAM) -> BOOL {
    trampoline::guard(|| {
        let state_ptr =
            std::ptr::with_exposed_provenance_mut::<FindWindowState>(lparam.0.cast_unsigned());
        if state_ptr.is_null() {
            return BOOL(0);
        }
        // SAFETY: `lparam` points to `FindWindowState` on the stack of `activate_pid`, which lives
        // for the entire synchronous `EnumWindows` call.
        let state = unsafe { &mut *state_ptr };
        let mut pid = 0_u32;
        // SAFETY: queries owning process id of `hwnd`.
        let _tid = unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        // SAFETY: checks whether `hwnd` is a visible, non-toolwindow top-level window with a title
        // (skips Windows IME/UAC overlay windows such as `UAC_InputIndicatorOverlayWnd`).
        let visible = unsafe { IsWindowVisible(hwnd).as_bool() };
        if pid == state.target_pid && visible {
            // SAFETY: reads extended style bits of the live enumerated window.
            let ex = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) }.cast_unsigned();
            let tool = usize::try_from(WS_EX_TOOLWINDOW.0).unwrap_or(0);
            // SAFETY: reads title length of the live enumerated window.
            let title_len = unsafe { GetWindowTextLengthW(hwnd) };
            if (ex & tool) == 0 && title_len > 0 {
                state.found = Some(hwnd);
                return BOOL(0);
            }
        }
        BOOL(1)
    })
}

/// Returns `true` when `name` matches Emblem's executable filename (`emblem.exe`), ignoring ASCII
/// case. Used by [`activate_pid`] so a stale/recycled PID can never activate an unrelated process.
fn is_emblem_executable(name: Option<&str>) -> bool {
    name.is_some_and(|n| n.eq_ignore_ascii_case(EXECUTABLE_NAME))
}

/// Brings an already-running Emblem process (`pid`) to the foreground.
pub fn activate_pid(pid: i32) -> bool {
    let Ok(target_pid) = u32::try_from(pid) else {
        return false;
    };
    if target_pid == 0 || target_pid == std::process::id() {
        return false;
    }
    if !is_emblem_executable(crate::proc::process_name(pid).as_deref()) {
        return false;
    }
    // SAFETY: allows the existing instance to take foreground focus.
    let _allowed = unsafe { AllowSetForegroundWindow(target_pid) };
    let mut state = FindWindowState {
        target_pid,
        found: None,
    };
    let lparam = LPARAM((&raw mut state).expose_provenance().cast_signed());
    // SAFETY: `state` lives on the stack for the whole synchronous `EnumWindows` call.
    let _enum_res = unsafe { EnumWindows(Some(find_window_for_pid), lparam) };
    let Some(hwnd) = state.found else {
        return false;
    };
    // SAFETY: restores the window if minimized and brings it to the foreground.
    if unsafe { IsIconic(hwnd).as_bool() } {
        // SAFETY: `hwnd` is a live top-level window.
        let _was = unsafe { ShowWindow(hwnd, SW_RESTORE) };
    }
    // SAFETY: brings `hwnd` to the foreground.
    unsafe { SetForegroundWindow(hwnd).as_bool() }
}

/// May `open_external` open `url`?
pub fn may_open_external(url: &ExternalUrl, confirmed: bool) -> bool {
    confirmed || url.opens_without_asking()
}

/// Opens `url` via the Windows shell (`ShellExecuteW`) when allowed by `may_open_external`.
pub fn open_external(url: &ExternalUrl, confirmed: bool) -> bool {
    if !may_open_external(url, confirmed) {
        return false;
    }
    shell_open(url.as_str())
}

/// Opens an `https://` URL in the user's default browser via `ShellExecuteW` (used by the
/// "WebView2 runtime missing" page so Emblem itself opens no network connection — R2).
pub fn open_https_url(url: &str) -> bool {
    if !url.starts_with("https://") {
        return false;
    }
    shell_open(url)
}

fn shell_open(target: &str) -> bool {
    let wide = HSTRING::from(target);
    // SAFETY: `ShellExecuteW` with `"open"` and a valid NUL-terminated `HSTRING`; return value
    // > 32 indicates success per Win32 documentation.
    let res = unsafe { ShellExecuteW(None, w!("open"), &wide, None, None, SW_SHOWNORMAL) };
    res.0.expose_provenance() > 32
}

/// The name of the app registered for `url`'s scheme (`None` in W1; the UI names the scheme).
pub fn app_name_for(_url: &ExternalUrl) -> Option<String> {
    None
}

/// An edit command for the first responder (matching `emblem-sys-mac::Edit`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edit {
    Undo,
    Redo,
}

/// On Windows, WebView2 handles Ctrl+Z/Y directly when focused (Plan audit `c12`).
pub fn send_edit(_edit: Edit) -> bool {
    false
}

/// What an About panel shows (matching `emblem-sys-mac::AboutInfo`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AboutInfo<'a> {
    pub name: &'a str,
    pub unbundled_version: &'a str,
    pub credits: &'a str,
}

/// No native About panel on Windows in W1.
pub fn show_about(_info: &AboutInfo<'_>) -> bool {
    false
}

/// No native menu bar Help search on Windows.
pub fn set_help_menu(_title: &str) -> bool {
    true
}

/// No native menu bar on Windows: there is no item to rename, and nothing to build instead.
pub fn rename_menu_item(_menu: &str, _from: &str, _to: &str) -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn activate_pid_refuses_zero_negative_and_self() {
        assert!(!activate_pid(0));
        assert!(!activate_pid(-1));
        if let Ok(self_pid) = i32::try_from(std::process::id()) {
            assert!(!activate_pid(self_pid));
        }
    }

    #[test]
    fn is_emblem_executable_checks_image_name_case_insensitively() {
        assert!(is_emblem_executable(Some("emblem.exe")));
        assert!(is_emblem_executable(Some("Emblem.EXE")));
        assert!(!is_emblem_executable(Some("notepad.exe")));
        assert!(!is_emblem_executable(Some("emblem-bench.exe")));
        assert!(!is_emblem_executable(None));
    }

    #[test]
    fn activate_pid_refuses_non_emblem_process() {
        let Ok(mut child) = std::process::Command::new("ping.exe")
            .args(["-n", "6", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
        else {
            return;
        };
        let child_pid = i32::try_from(child.id()).unwrap_or(-1);
        let activated = activate_pid(child_pid);
        let _killed = child.kill();
        let _waited = child.wait();
        assert!(!activated, "must refuse activating a non-Emblem process");
    }

    #[test]
    fn open_https_url_refuses_non_https_schemes() {
        assert!(!open_https_url("http://example.com"));
        assert!(!open_https_url("file:///C:/Windows/win.ini"));
        assert!(!open_https_url("javascript:alert(1)"));
    }
}
