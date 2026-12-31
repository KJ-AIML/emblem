#![cfg(windows)]
//! `emblem-sys-win` (L5): the Windows system layer (ADR-007).
//!
//! Real W1–W2 modules: `trampoline`, `host_view`, `overlay`, `window`, `time_zone`, `os`, `app`,
//! `dock` (`reveal_in_finder`), `user_temp`, `key_watch` (`control_down`), `pressure`, `proc`.
//! Remaining modules expose the exact facade signatures used by `apps/emblem` (`platform::sys`)
//! and fail closed / no-op cleanly until W3–W6.
//!
//! Layer rules: ADR-001 "Crate tree", ADR-007; checked by `cargo xtask verify` (`layers`, `unsafe`).
//! L5 crates never depend on each other.

pub mod app;
pub mod auth;
pub mod away;
pub mod dock;
mod error;
pub mod host_view;
pub mod icon;
pub mod key_watch;
pub mod keyboard;
pub mod keychain;
pub mod lazy_menu;
pub mod os;
pub mod outside_watch;
pub mod overlay;
pub mod panels;
pub mod pasteboard;
pub mod peer;
pub mod pipe;
pub mod pressure;
pub mod proc;
pub mod relaunch;
pub mod safari;
pub mod search_import;
pub mod share;
pub mod single_instance;
mod sink;
pub mod staged;
pub mod time_zone;
pub mod trampoline;
pub mod trash;
pub mod user_temp;
pub mod window;

pub use app::{
    AboutInfo, Edit, activate_pid, rename_menu_item, send_edit, set_help_menu, show_about,
};
pub use dock::{Dock, reveal_in_finder};
pub use error::SysError;
pub use host_view::{HostView, KeyAt, KeyDown};
pub use overlay::Overlay;
pub use pressure::PressureSubscription;
pub use user_temp::user_temp_dir;
pub use window::{Pointer, is_full_screen, pointer, set_traffic_lights_hidden};
