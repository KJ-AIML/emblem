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
mod look;
mod newtab;
mod settings;
mod updates;

pub use budgets::Budgets;
pub use fields::{FLAG_PREFIX, FieldKind, FieldMeta, HOST_SET_MAX, Section, Status, duration_text};
pub use flags::{FlagGetter, Flags, GRADUATED};
pub use keymap::{KeyBinding, Keymap, SystemAction, SystemKey, WindowAction, WindowKey};
pub use look::{TintStrength, WindowStyle};
pub use newtab::{
    NEWTAB_MAX_HIDDEN, NEWTAB_MAX_LABEL_CHARS, NEWTAB_MAX_PINS, NEWTAB_MAX_WALLPAPER_NAME,
    NEWTAB_SCRIM_DEFAULT, NEWTAB_SCRIM_MAX, NewTabCanvas, NewTabSettings, NewTabShortcut,
    NewTabSites, TileSource, WallpaperPreset, clamp_newtab_scrim, is_safe_wallpaper_filename,
    normalize_site_key, sanitize_shortcut, site_key_from_url,
};
pub use settings::{
    SIDEBAR_WIDTH_DEFAULT, SIDEBAR_WIDTH_MAX, SIDEBAR_WIDTH_MIN, SearchEngine, Settings,
    SpaceMotion, TabsPosition, clamp_sidebar_width,
};
pub use updates::{FEED_URL, UPDATE_ASSET_HOSTS, UPDATE_KEY};
