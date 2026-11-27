//! Concealed clipboard contract on Windows (W5 implements Windows clipboard exclusion formats).

use emblem_primitives::Secret;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Board {
    General,
    Named(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PasteboardError {
    #[error("no concealed clipboard yet (P7 W5)")]
    Unavailable,
}

pub fn put_concealed(_board: &Board, _s: &Secret) -> Result<i64, PasteboardError> {
    Err(PasteboardError::Unavailable)
}

pub fn change_count(_board: &Board) -> i64 {
    0
}

pub fn clear_if_unchanged(_board: &Board, _count: i64) -> bool {
    false
}
