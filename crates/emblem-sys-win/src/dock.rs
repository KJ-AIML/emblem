//! Taskbar download progress (`ITaskbarList3`, P7 W4) and Explorer reveal (`reveal_in_finder`).

#![allow(unsafe_code)]

use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::UI::Shell::{
    ITaskbarList2, ITaskbarList3, ShellExecuteW, TBPF_INDETERMINATE, TBPF_NOPROGRESS, TBPF_NORMAL,
    TaskbarList,
};
use windows::Win32::UI::WindowsAndMessaging::{IsWindow, SW_SHOWNORMAL};
use windows::core::{HSTRING, w};

/// Main GPUI window `HWND` registered by `HostView::attach` so `Dock::show` can drive
/// `ITaskbarList3::SetProgressValue` without changing `apps/emblem`'s `Dock::show` signature.
static MAIN_HWND: AtomicUsize = AtomicUsize::new(0);

/// Records the main GPUI window `HWND` for taskbar progress updates.
pub(crate) fn register_main_window(hwnd: HWND) {
    MAIN_HWND.store(hwnd.0.expose_provenance(), Ordering::Relaxed);
}

/// Clears the main GPUI window `HWND` if it matches `hwnd`.
pub(crate) fn unregister_main_window(hwnd: HWND) {
    let raw = hwnd.0.expose_provenance();
    let _prev = MAIN_HWND.compare_exchange(raw, 0, Ordering::Relaxed, Ordering::Relaxed);
}

/// Tells the Windows Shell whether `hwnd` is hosting a fullscreen video (`ITaskbarList2::MarkFullscreenWindow`)
/// so the Windows Taskbar reliably hides behind fullscreen content and returns on exit.
pub(crate) fn mark_fullscreen(hwnd: HWND, fullscreen: bool) {
    // SAFETY: instantiates the shell `TaskbarList` COM object on the STA UI thread.
    let Ok(tb) =
        (unsafe { CoCreateInstance::<_, ITaskbarList2>(&TaskbarList, None, CLSCTX_INPROC_SERVER) })
    else {
        return;
    };
    // SAFETY: `HrInit` must be called before other `ITaskbarList2` methods.
    if unsafe { tb.HrInit() }.is_ok() {
        // SAFETY: updates Windows Shell fullscreen state for our live `hwnd`.
        let _ok = unsafe { tb.MarkFullscreenWindow(hwnd, fullscreen) };
    }
}

fn current_main_window() -> Option<HWND> {
    let raw = MAIN_HWND.load(Ordering::Relaxed);
    if raw == 0 {
        return None;
    }
    let hwnd = HWND(std::ptr::with_exposed_provenance_mut(raw));
    // SAFETY: `IsWindow` safely validates any `HWND` on the UI thread.
    unsafe { IsWindow(Some(hwnd)).as_bool() }.then_some(hwnd)
}

/// What the taskbar badge/progress shows (mirrors `emblem-sys-mac::DockLook`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DockLook {
    pub running: usize,
    pub percent: Option<u8>,
}

impl DockLook {
    pub fn of(running: usize, fraction: Option<f64>) -> DockLook {
        let percent = fraction.filter(|_| running > 0).map(|f| {
            let p = (f.clamp(0.0, 1.0) * 100.0).floor();
            (0_u8..=100).find(|n| f64::from(*n) >= p).unwrap_or(100)
        });
        DockLook { running, percent }
    }
}

/// Pure representation of what `ITaskbarList3` should display for a [`DockLook`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TaskbarMode {
    None,
    Indeterminate,
    Normal(u8),
}

fn taskbar_mode(look: DockLook) -> TaskbarMode {
    if look.running == 0 {
        TaskbarMode::None
    } else if let Some(pct) = look.percent {
        TaskbarMode::Normal(pct.min(100))
    } else {
        TaskbarMode::Indeterminate
    }
}

/// Taskbar progress tracker backed by `ITaskbarList3::SetProgressValue` / `SetProgressState`.
#[derive(Default)]
pub struct Dock {
    shown: DockLook,
    taskbar: Option<ITaskbarList3>,
    init_tried: bool,
}

impl Dock {
    pub fn show(&mut self, running: usize, fraction: Option<f64>) {
        let next = DockLook::of(running, fraction);
        if next == self.shown {
            return;
        }
        self.shown = next;
        let Some(hwnd) = current_main_window() else {
            return;
        };
        if !self.init_tried {
            self.init_tried = true;
            // SAFETY: instantiates the shell `TaskbarList` COM class on the STA UI thread.
            if let Ok(tb) = unsafe {
                CoCreateInstance::<_, ITaskbarList3>(&TaskbarList, None, CLSCTX_INPROC_SERVER)
            } {
                // SAFETY: `HrInit` must be called once before other `ITaskbarList3` methods.
                if unsafe { tb.HrInit() }.is_ok() {
                    self.taskbar = Some(tb);
                }
            }
        }
        let Some(tb) = &self.taskbar else {
            return;
        };
        match taskbar_mode(next) {
            TaskbarMode::None => {
                // SAFETY: clears taskbar progress indicator on our live main `HWND`.
                let _ok = unsafe { tb.SetProgressState(hwnd, TBPF_NOPROGRESS) };
            }
            TaskbarMode::Indeterminate => {
                // SAFETY: sets indeterminate taskbar progress on our live main `HWND`.
                let _ok = unsafe { tb.SetProgressState(hwnd, TBPF_INDETERMINATE) };
            }
            TaskbarMode::Normal(pct) => {
                // SAFETY: sets determinate taskbar progress state on our live main `HWND`.
                let _s = unsafe { tb.SetProgressState(hwnd, TBPF_NORMAL) };
                // SAFETY: updates completed/total percentage on our live main `HWND`.
                let _v = unsafe { tb.SetProgressValue(hwnd, u64::from(pct), 100) };
            }
        }
    }
}

/// Reveals `path` selected in Windows Explorer (`explorer.exe /select,"<path>"`).
pub fn reveal_in_finder(path: &Path) -> bool {
    let Some(text) = path.to_str() else {
        return false;
    };
    let arg = HSTRING::from(format!("/select,\"{text}\""));
    // SAFETY: launches Explorer selecting `path`; return > 32 indicates success.
    let res = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            w!("explorer.exe"),
            &arg,
            None,
            SW_SHOWNORMAL,
        )
    };
    res.0.expose_provenance() > 32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dock_look_and_taskbar_mode_cover_idle_indeterminate_and_percent() {
        let idle = DockLook::of(0, Some(0.5));
        assert_eq!(idle.percent, None);
        assert_eq!(taskbar_mode(idle), TaskbarMode::None);

        let ind = DockLook::of(2, None);
        assert_eq!(ind.percent, None);
        assert_eq!(taskbar_mode(ind), TaskbarMode::Indeterminate);

        let half = DockLook::of(1, Some(0.427));
        assert_eq!(half.percent, Some(42));
        assert_eq!(taskbar_mode(half), TaskbarMode::Normal(42));

        let clamped = DockLook::of(1, Some(1.5));
        assert_eq!(clamped.percent, Some(100));
        assert_eq!(taskbar_mode(clamped), TaskbarMode::Normal(100));
    }
}
