//! Key watcher for the recent-tab switcher (audit `c12`).

#![allow(unsafe_code)]

use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_CONTROL};

/// A key the switcher reacts to (mirrors `emblem-sys-mac::key_watch::WatchedKey`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchedKey {
    Tab { back: bool },
    Up,
    Down,
    Escape,
    ControlUp,
    Other,
}

/// Global keyboard hook is not installed on Windows in W1 (Plan audit `c12`).
pub fn start(_on_event: Box<dyn FnMut(WatchedKey) -> bool>) -> bool {
    false
}

/// No-op when no watcher is active.
pub fn stop() {}

/// Whether a watcher is active (`false` in W1).
pub fn is_live() -> bool {
    false
}

/// Whether Ctrl is currently held down (`GetAsyncKeyState(VK_CONTROL)` high bit).
pub fn control_down() -> bool {
    // SAFETY: `GetAsyncKeyState` is a pure read of keyboard state for a valid virtual-key code.
    let state = unsafe { GetAsyncKeyState(i32::from(VK_CONTROL.0)) };
    state < 0
}
