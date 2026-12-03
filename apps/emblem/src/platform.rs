//! The platform facade (P7 audit `b7`): every OS-specific system or web-engine import in
//! `apps/emblem` goes through this module so the rest of the app stays platform-agnostic.
//!
//! On macOS this re-exports `emblem_sys_mac` as `sys` and `emblem_web_wk::WkEngine` as
//! `PageEngine`. On Windows (P7 W1) it re-exports `emblem_sys_win` and `emblem_web_wv2::WvEngine`.

#[cfg(windows)]
use std::path::PathBuf;

use emblem_blueprint::Keymap;

#[cfg(target_os = "macos")]
pub use emblem_sys_mac as sys;
#[cfg(target_os = "macos")]
pub use emblem_web_wk::{DownloadSetup, EventSink, WkEngine as PageEngine};

#[cfg(windows)]
pub use emblem_sys_win as sys;
#[cfg(windows)]
pub use emblem_web_wv2::{DownloadSetup, EventSink, WvEngine as PageEngine};

/// Installs the panic sink for the web engine's FFI trampoline (R5).
#[cfg(target_os = "macos")]
pub fn set_web_panic_sink(sink: fn(&str)) {
    emblem_web_wk::wk::set_sink(sink);
}

/// Installs the panic sink for the web engine's FFI trampoline (R5).
#[cfg(windows)]
pub fn set_web_panic_sink(sink: fn(&str)) {
    emblem_web_wv2::wv::set_sink(sink);
}

/// The active OS keymap: Mac `cmd-*` bindings on macOS, PC `ctrl-*` bindings (`Keymap::for_pc`)
/// on Windows (P7 audit `b6`).
#[cfg(target_os = "macos")]
pub fn keymap() -> Keymap {
    Keymap::default()
}

/// The active OS keymap: PC `ctrl-*` bindings (`Keymap::for_pc`) on Windows (P7 audit `b6`).
#[cfg(windows)]
pub fn keymap() -> Keymap {
    Keymap::default().for_pc()
}

/// The Paste-and-Go / plain-paste chord on this platform (`cmd-shift-v` on macOS, `ctrl-shift-v`
/// on Windows).
#[cfg(target_os = "macos")]
pub const PLAIN_PASTE_ACCEL: &str = "cmd-shift-v";

/// The Paste-and-Go / plain-paste chord on Windows.
#[cfg(windows)]
pub const PLAIN_PASTE_ACCEL: &str = "ctrl-shift-v";

/// Close Tab's first step (QA F-D): `true` when a native panel had the keyboard (the About panel):
/// it was closed (or, a sheet or a file panel, left alone) and no tab may close.
#[cfg(target_os = "macos")]
pub fn close_tab_in_native_panel() -> bool {
    emblem_sys_mac::close_tab_in_native_panel()
}

/// Windows: the app shows no native panel of its own that ⌘W/Ctrl+W could reach.
#[cfg(windows)]
pub fn close_tab_in_native_panel() -> bool {
    false
}

/// The OS's file panels are in, so a page can ask the person for a file. The Welcome page offers
/// "Bring your bookmarks" only then (`welcome::light_layout`), and the Bookmarks page offers
/// "Import…" and "Export…" only then.
#[cfg(target_os = "macos")]
pub const CAN_PICK_FILE: bool = true;

/// Windows: `emblem_sys_win::panels` answer "cancelled" at once until W4, so a "Choose file…"
/// would do nothing: the Welcome page does not offer the step, and the Bookmarks page does not
/// show "Import…" and "Export…".
#[cfg(windows)]
pub const CAN_PICK_FILE: bool = false;

/// Whether the local script socket (`emblem-bench`, `emblem-mcp`, parity `G-05`) is wired on this
/// OS. The Settings page dims `script_socket` when false (`B-03`).
#[cfg(target_os = "macos")]
pub const HAS_SCRIPT_SOCKET: bool = true;

/// Windows: the script socket is not wired yet (parity `G-05`, issue #17).
#[cfg(windows)]
pub const HAS_SCRIPT_SOCKET: bool = false;

/// Whether Microsoft Edge WebView2 Runtime is missing on this machine. Windows only: on macOS
/// WebKit ships with the OS and nothing asks.
#[cfg(windows)]
pub fn webview2_missing() -> bool {
    emblem_web_wv2::env::runtime_version().is_none()
}

/// Starts WebView2 environment creation early on Windows (before GPUI initializes DirectX/shaders)
/// and, when `warm_store` is `Some`, kicks off the first WebView2 controller so `msedgewebview2.exe`
/// boots in parallel with GPUI (Issue #53).
#[cfg(windows)]
pub fn prewarm_web_engine(
    profile_dir: &std::path::Path,
    warm_store: Option<&emblem_primitives::StoreKey>,
) {
    emblem_web_wv2::prewarm_environment(profile_dir, warm_store);
}

/// The OS-native application-data root (`%LOCALAPPDATA%`) on Windows (P7 `b1`). macOS keeps
/// opening profiles under the home folder (`wiring::open_profile_current`), so it has no caller
/// there.
#[cfg(windows)]
pub fn data_root() -> Option<PathBuf> {
    emblem_store::data_root(emblem_store::Platform::Windows, |k| std::env::var_os(k))
}
