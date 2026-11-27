//! The platform facade (P7 audit `b7`): every OS-specific system or web-engine import in
//! `apps/emblem` goes through this module so the rest of the app stays platform-agnostic.
//!
//! On macOS this re-exports `emblem_sys_mac` as `sys` and `emblem_web_wk::WkEngine` as
//! `PageEngine`. On Windows (W1) it will re-export `emblem_sys_win` and `emblem_web_wv2`.

#[cfg(target_os = "macos")]
pub use emblem_sys_mac as sys;
#[cfg(target_os = "macos")]
pub use emblem_web_wk::{DownloadSetup, EventSink, WkEngine as PageEngine};

/// Installs the panic sink for the web engine's FFI trampoline (R5).
#[cfg(target_os = "macos")]
pub fn set_web_panic_sink(sink: fn(&str)) {
    emblem_web_wk::wk::set_sink(sink);
}
