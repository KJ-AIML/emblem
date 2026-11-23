//! The clipboard's clock (P4 decision 17): a copied password is cleared after `CLIP_CLEAR_MS`,
//! and only if nothing else was copied since (the pasteboard's change count is unchanged).

use emblem_primitives::Millis;

/// One copy waiting to be cleared.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClipGuard {
    pub change_count: i64,
    pub due: Millis,
}

/// Is it time to clear, and is the clipboard still ours?
pub fn should_clear(g: &ClipGuard, now_count: i64, now: Millis) -> bool {
    now >= g.due && now_count == g.change_count
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clears_only_when_due_and_unchanged() {
        let g = ClipGuard {
            change_count: 4,
            due: Millis(90_000),
        };
        assert!(!should_clear(&g, 4, Millis(89_999)));
        assert!(should_clear(&g, 4, Millis(90_000)));
        assert!(should_clear(&g, 4, Millis(200_000)));
        assert!(
            !should_clear(&g, 5, Millis(90_000)),
            "something else was copied"
        );
    }
}
