//! `emblem-sys-mac` (L5): the macOS system layer: NSView hosting in GPUI windows, overlay windows,
//! memory pressure, process memory and CPU time, the GPUI window's drawable count (`window`), the
//! Safari version, the time zone (`time_zone`), the Dock tile while downloads run (`dock`), and
//! the running app (`app`: activate another instance, edit commands for the first responder), and
//! the open and save panels for the bookmarks file (`panels`). `unsafe` is allowed here and in
//! `emblem-web-wk` only (ADR-002, R8): each `unsafe` block has a `// SAFETY:` line directly above
//! it, and every FFI callback goes through `trampoline::guard` (R5).
//!
//! Layer rules: ADR-001 "Crate tree"; checked by `cargo xtask verify` (layers, unsafe).
//! L5 crates never depend on each other.

pub mod app;
pub mod dock;
mod error;
pub mod host_view;
pub mod overlay;
pub mod panels;
pub mod pressure;
pub mod proc;
pub mod safari;
pub mod time_zone;
pub mod trampoline;
pub mod window;
pub use app::{Edit, activate_pid, send_edit};
pub use dock::{Dock, reveal_in_finder};
pub use error::SysError;
pub use host_view::HostView;
pub use overlay::Overlay;
pub use pressure::PressureSubscription;
