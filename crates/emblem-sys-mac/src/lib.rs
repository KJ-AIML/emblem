//! `emblem-sys-mac` (L5): the macOS system layer: NSView hosting in GPUI windows, overlay windows,
//! memory pressure, process memory and CPU time, the GPUI window's drawable count, traffic lights and full-screen state (`window`), the
//! Safari version, the time zone (`time_zone`), the Dock tile while downloads run (`dock`), and
//! the running app (`app`: activate another instance, edit commands for the first responder), and
//! the open and save panels for the bookmarks file and a saved page (`panels`), the vault's
//! keychain, Touch ID, clipboard and Trash (`keychain`, `auth`, `pasteboard`, `trash`; P4), the share picker
//! (`share`), the menus filled when they open (`lazy_menu`), the switcher's key watch (`key_watch`), the guard that keeps a page's keys out of GPUI's text input (`key_guard`), and the updater's system half (F15):
//! `unpack` (our own reader of the update archive: hostile input, every limit enforced), `staged`
//! (the staging folder, verified from its own files), `relaunch` (the swap at launch: an atomic
//! exchange of the new bundle for the old one, the old kept beside it, then the new app opened),
//! `quarantine` (the download mark taken off a tree we unpacked) and `os` (the macOS version). `unsafe` is allowed here and in
//! `emblem-web-wk` only (ADR-002, R8): each `unsafe` block has a `// SAFETY:` line directly above
//! it, and every FFI callback goes through `trampoline::guard` (R5).
//!
//! Layer rules: ADR-001 "Crate tree"; checked by `cargo xtask verify` (layers, unsafe).
//! L5 crates never depend on each other.

pub mod app;
pub mod auth;
pub mod away;
pub mod dock;
mod error;
pub mod host_view;
mod key_guard;
pub mod key_watch;
pub mod keychain;
pub mod keychain_file;
pub mod lazy_menu;
pub mod os;
pub mod overlay;
pub mod panels;
pub mod pasteboard;
pub mod peer;
pub mod pressure;
pub mod proc;
pub mod quarantine;
pub mod relaunch;
pub mod safari;
pub mod search_import;
pub mod share;
pub mod staged;
pub mod time_zone;
pub mod trampoline;
pub mod trash;
pub mod unpack;
pub mod user_temp;
pub mod window;
pub use app::{
    AboutInfo, CloseTabTarget, Edit, activate_pid, close_tab_in_native_panel, close_tab_target_of,
    rename_menu_item, send_edit, set_help_menu, show_about,
};
pub use dock::{Dock, reveal_in_finder};
pub use error::SysError;
pub use host_view::{HostView, KeyAt, KeyDown};
pub use overlay::Overlay;
pub use pressure::PressureSubscription;
pub use user_temp::user_temp_dir;
pub use window::{Pointer, is_full_screen, pointer, set_traffic_lights_hidden};
