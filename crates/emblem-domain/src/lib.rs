//! `emblem-domain` (L2): the browser's rules as pure data and functions: tabs (lifecycle, order,
//! drop) < session < address (interpret, rank) < shield (lists to IR) < curtain < history <
//! bookmarks < downloads < vault (offers) < reader < crx < spaces.
//!
//! So far: the tab strip and the lifecycle state machine (`tabs`, R1), the events that change
//! the state (`events`), the state they change (`state`), the session document that brings the
//! tabs back after a restart (`session`), the browsing `history` and the address field's rules
//! (`address`: interpret what was typed, rank the suggestions).
//!
//! Layer rules: ADR-001 "Crate tree"; checked by `cargo xtask verify` (layers, purity).
//! Pure crate: no IO, no wall clock, no threads, no tokio, no redb, no gpui, no objc2.

pub mod address;
pub mod events;
pub mod history;
mod persistence;
pub mod session;
pub mod state;
pub mod tabs;

pub use address::{Intent, Suggestion, interpret, rank};
pub use events::Event;
pub use history::History;
pub use persistence::Persistence;
pub use session::{SessionDoc, SessionError, SessionTab};
pub use state::BrowserState;
pub use tabs::{ClosedTab, Hold, Life, Pressure, Strip, Tab, TabOrigin, Transition};
