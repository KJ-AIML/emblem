//! `emblem-blueprint` (L1): the settings schema and its defaults, feature flags (default off, R6),
//! the keymap and the memory budgets.
//!
//! Layer rules: ADR-001 "Crate tree"; checked by `cargo xtask verify` (layers, purity).
//! Pure crate: no IO, no wall clock, no threads, no tokio.

mod budgets;
mod flags;
mod keymap;
mod settings;

pub use budgets::Budgets;
pub use flags::{FlagGetter, Flags};
pub use keymap::{KeyBinding, Keymap};
pub use settings::{SearchEngine, Settings, TabsPosition};
