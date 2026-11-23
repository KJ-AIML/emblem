//! The clipboard for a copied password (P4 decision 17): prepared `currentHostOnly` (no Universal
//! Clipboard), with the string plus `org.nspasteboard.ConcealedType` and
//! `org.nspasteboard.TransientType`; cleared later only if its change count is unchanged.
//!
//! A test world and every test use a named pasteboard (`Board::Named("app.emblem.test.<name>")`),
//! never the person's (`Board::General`).
//!
//! P4 Task 0: nothing is written; every call answers `Unavailable`, 0 or `false` (Stream A).

use emblem_primitives::Secret;

/// Which pasteboard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Board {
    /// The person's clipboard (the real world only).
    General,
    /// A named pasteboard, `app.emblem.test.<name>` (tests and test worlds).
    Named(String),
}

/// Why a write failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PasteboardError {
    #[error("no pasteboard here")]
    Unavailable,
}

/// Puts `s` on `board`, concealed and transient, this Mac only; answers the new change count.
pub fn put_concealed(_board: &Board, _s: &Secret) -> Result<i64, PasteboardError> {
    Err(PasteboardError::Unavailable)
}

/// The board's change count now.
pub fn change_count(_board: &Board) -> i64 {
    0
}

/// Clears `board` if its change count is still `count`; answers whether it did.
pub fn clear_if_unchanged(_board: &Board, _count: i64) -> bool {
    false
}

/// Puts plain `text` on `board` (a username: a normal copy); answers the new change count.
pub fn put_text(_board: &Board, _text: &str) -> Result<i64, PasteboardError> {
    Err(PasteboardError::Unavailable)
}
