//! A copied password waiting to be cleared (P4 decision 17): one one-shot timer at
//! `clear_after_ms` (90 s) that clears the clipboard only if its change count is unchanged (the
//! board's own `clear_if_unchanged`); quitting clears it at once on the same condition. No copy,
//! no timer; a second copy replaces the first's wait. The timer is the clock: its wake is never
//! weighed against the wall clock (`ClipGuard::due` is when it was meant for, kept for the record).

use emblem_domain::vault::clip::ClipGuard;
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

    /// The one-shot timer of copy `serial` fired: the board is cleared if that copy is still the
    /// one waiting and the board agrees its change count is unchanged (nothing copied since).
    /// Answers whether it was cleared. The wait is over either way (one timer per copy).
    ///
    /// The timer IS the clock (V-M2): its wake is not checked against the wall clock (`SystemTime`
    /// may step back, or be slewed, while the monotonic timer runs), so a wake can never be judged
    /// "not yet" and its wait dropped with nothing cleared and no timer left.
    pub fn due(&mut self, serial: u64, board: &mut dyn SecretBoard) -> bool {
        match self.waiting {
            Some((waiting, _)) if waiting == serial => {}
            _ => return false,
        }
        self.waiting
            .take()
            .is_some_and(|(_, guard)| board.clear_if_unchanged(guard.change_count))
    }

    /// The app quits (V-M1): a copy still waiting is cleared now, if nothing was copied since (its
    /// timer dies with the process). Answers whether it was cleared.
    pub fn quit(&mut self, board: &mut dyn SecretBoard) -> bool {
        self.waiting
            .take()
            .is_some_and(|(_, guard)| board.clear_if_unchanged(guard.change_count))
    }
}
