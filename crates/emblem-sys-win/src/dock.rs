//! Taskbar download progress (W4) and Explorer reveal (`reveal_in_finder`).

#![allow(unsafe_code)]

use std::path::Path;

use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, w};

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

/// Taskbar progress tracker (W4 wires `ITaskbarList3::SetProgressValue`).
#[derive(Default)]
pub struct Dock {
    shown: DockLook,
}

impl Dock {
    pub fn show(&mut self, running: usize, fraction: Option<f64>) {
        self.shown = DockLook::of(running, fraction);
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
