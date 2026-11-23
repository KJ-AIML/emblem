//! A copied password waiting to be cleared (P4 decision 17): one one-shot timer at
//! `clear_after_ms` (90 s) that clears the clipboard only if its change count is unchanged
//! (`emblem_domain::vault::clip::should_clear`, then the board's own `clear_if_unchanged`). No copy,
//! no timer; a second copy replaces the first's wait.

use emblem_domain::vault::clip::{ClipGuard, should_clear};
use emblem_engine::SecretBoard;
use emblem_primitives::Millis;

/// The copy waiting to be cleared, if any.
#[derive(Debug, Default)]
pub struct Clip {
    waiting: Option<(u64, ClipGuard)>,
    serial: u64,
}

impl Clip {
    /// A password was put on the board, which then had change count `count`, at `now`: it is to
    /// be cleared `after_ms` later. Answers the serial its one timer carries.
    pub fn copied(&mut self, count: i64, now: Millis, after_ms: u64) -> u64 {
        self.serial = self.serial.saturating_add(1);
        self.waiting = Some((
            self.serial,
            ClipGuard {
                change_count: count,
                due: Millis(now.0.saturating_add(after_ms)),
            },
        ));
        self.serial
    }

    /// The guard of the copy waiting, if any.
    #[cfg(test)]
    pub fn guard(&self) -> Option<&ClipGuard> {
        self.waiting.as_ref().map(|(_, g)| g)
    }

    /// The timer of copy `serial` ran out at `now`: the board is cleared if the domain says it is
    /// time and the clipboard is still ours, and the board agrees its count is unchanged. Answers
    /// whether it was cleared. The wait is over either way (one timer per copy).
    pub fn due(&mut self, serial: u64, board: &mut dyn SecretBoard, now: Millis) -> bool {
        let Some((waiting, guard)) = self.waiting else {
            return false;
        };
        if waiting != serial {
            return false;
        }
        self.waiting = None;
        should_clear(&guard, board.change_count(), now)
            && board.clear_if_unchanged(guard.change_count)
    }
}
