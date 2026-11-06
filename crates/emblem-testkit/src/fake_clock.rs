//! `FakeClock`: a `Clock` that moves only when a test says so.

use std::cell::Cell;

use emblem_primitives::{Clock, Millis};

/// A clock that stands still until `advance` (or a write to `now`) moves it. It counts
/// milliseconds as `Millis` does, from whatever start the test picks.
///
/// It uses a `Cell`, so it is not `Sync`: one test thread owns it, and code that runs on another
/// thread is handed readings, not the clock.
#[derive(Debug, Default)]
pub struct FakeClock {
    /// The reading, in ms. A test may set it, forwards or backwards (a real clock can jump).
    pub now: Cell<u64>,
}

impl FakeClock {
    /// A clock that reads `start` ms.
    pub fn new(start: u64) -> FakeClock {
        FakeClock {
            now: Cell::new(start),
        }
    }

    /// Moves the clock on by `ms`. It saturates at `u64::MAX` instead of wrapping.
    pub fn advance(&self, ms: u64) {
        self.now.set(self.now.get().saturating_add(ms));
    }
}

impl Clock for FakeClock {
    fn now(&self) -> Millis {
        Millis(self.now.get())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_clock_reads_its_start_and_stands_still() {
        let c = FakeClock::new(1_000);
        assert_eq!(c.now(), Millis(1_000));
        assert_eq!(c.now(), Millis(1_000));
        assert_eq!(FakeClock::default().now(), Millis(0));
    }

    #[test]
    fn advance_moves_it_by_that_many_ms() {
        let c = FakeClock::new(5);
        c.advance(10);
        assert_eq!(c.now(), Millis(15));
        c.advance(0);
        assert_eq!(c.now(), Millis(15));
    }

    #[test]
    fn advance_saturates() {
        let c = FakeClock::new(u64::MAX - 1);
        c.advance(10);
        assert_eq!(c.now(), Millis(u64::MAX));
    }

    #[test]
    fn the_reading_can_be_set_backwards() {
        let c = FakeClock::new(100);
        c.now.set(40);
        assert_eq!(c.now(), Millis(40));
    }

    #[test]
    fn it_is_usable_as_a_trait_object() {
        let c = FakeClock::new(7);
        let dynamic: &dyn Clock = &c;
        c.advance(3);
        assert_eq!(dynamic.now(), Millis(10));
    }
}
