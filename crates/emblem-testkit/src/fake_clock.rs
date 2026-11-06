//! `FakeClock`: a `Clock` that moves only when a test says so.

use std::sync::atomic::{AtomicU64, Ordering};

use emblem_primitives::{Clock, Millis};

/// A clock that stands still until `advance` or `set` moves it. It counts milliseconds as
/// `Millis` does, from whatever start the test picks.
///
/// The reading is an atomic, so the clock is `Send + Sync` and can sit behind an
/// `Arc<dyn Clock>` (which is how `Engine::new` takes it) while the test keeps its own handle to
/// move it. (A `Cell` would make `Arc::new(FakeClock::new(0))` a clippy error:
/// `arc_with_non_send_sync`.)
#[derive(Debug, Default)]
pub struct FakeClock {
    now: AtomicU64,
}

impl FakeClock {
    /// A clock that reads `start` ms.
    pub fn new(start: u64) -> FakeClock {
        FakeClock {
            now: AtomicU64::new(start),
        }
    }

    /// Moves the clock on by `ms`. It saturates at `u64::MAX` instead of wrapping.
    pub fn advance(&self, ms: u64) {
        let _ = self
            .now
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |t| {
                Some(t.saturating_add(ms))
            });
    }

    /// Sets the reading, forwards or backwards (a real clock can jump).
    pub fn set(&self, ms: u64) {
        self.now.store(ms, Ordering::Relaxed);
    }
}

impl Clock for FakeClock {
    fn now(&self) -> Millis {
        Millis(self.now.load(Ordering::Relaxed))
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
        c.set(40);
        assert_eq!(c.now(), Millis(40));
    }

    #[test]
    fn it_can_be_shared_and_moved_through_the_handle_that_is_kept() {
        let kept = std::sync::Arc::new(FakeClock::new(5));
        let shared: std::sync::Arc<dyn Clock> = kept.clone();
        kept.advance(1);
        assert_eq!(shared.now(), Millis(6));
        // `Send + Sync` is what lets it sit behind an `Arc` without a lint.
        fn assert_sync<T: Send + Sync>(_: &T) {}
        assert_sync(&*kept);
    }

    #[test]
    fn it_is_usable_as_a_trait_object() {
        let c = FakeClock::new(7);
        let dynamic: &dyn Clock = &c;
        c.advance(3);
        assert_eq!(dynamic.now(), Millis(10));
    }
}
