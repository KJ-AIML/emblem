//! `emblem-blueprint` (L1): the settings schema and its defaults, feature flags (default off, R6),
//! the keymap, the memory budgets and where updates come from (`updates`: the feed address and the
//! public key, empty until the owner fills them).
//!
//! Layer rules: ADR-001 "Crate tree"; checked by `cargo xtask verify` (layers, purity).
//! Pure crate: no IO, no wall clock, no threads, no tokio.

mod budgets;
mod fields;
mod flags;
mod keymap;
mod settings;
mod updates;

pub use budgets::Budgets;
pub use fields::{FLAG_PREFIX, FieldKind, FieldMeta, HOST_SET_MAX, Section, Status, duration_text};
pub use flags::{FlagGetter, Flags};
pub use keymap::{KeyBinding, Keymap, SystemAction, SystemKey, WindowAction, WindowKey};
pub use settings::{
    SIDEBAR_WIDTH_DEFAULT, SIDEBAR_WIDTH_MAX, SIDEBAR_WIDTH_MIN, SearchEngine, Settings,
    TabsPosition, clamp_sidebar_width,
};
pub use updates::{FEED_URL, UPDATE_ASSET_HOSTS, UPDATE_KEY};
