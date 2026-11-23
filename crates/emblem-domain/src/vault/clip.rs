//! The clipboard's clock (P4 decision 17): a copied password is cleared after `CLIP_CLEAR_MS`,
//! and only if nothing else was copied since (the pasteboard's change count is unchanged).
//!
//! P4 Task 0: `should_clear` never clears (Stream B).

use emblem_primitives::Millis;

/// One copy waiting to be cleared.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClipGuard {
    pub change_count: i64,
    pub due: Millis,
}

/// Is it time to clear, and is the clipboard still ours?
pub fn should_clear(_g: &ClipGuard, _now_count: i64, _now: Millis) -> bool {
    false
}
