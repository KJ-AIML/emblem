//! `Millis` and `Clock`: time as the engine sees it.
//!
//! This crate is pure and never reads the wall clock. The engine asks a `Clock`; the real one
//! lives in the app, and a fake one lives in `emblem-testkit`.

/// A count of milliseconds on a monotonic clock. It only goes up, and it has no meaning as a
/// date: only the difference between two readings of the same clock does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Millis(pub u64);

/// A source of monotonic time.
pub trait Clock {
    fn now(&self) -> Millis;
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixed(u64);
    impl Clock for Fixed {
        fn now(&self) -> Millis {
            Millis(self.0)
        }
    }

    #[test]
    fn clock_is_usable_as_a_trait_object() {
        let c: &dyn Clock = &Fixed(42);
        assert_eq!(c.now(), Millis(42));
        assert!(Millis(1) < Millis(2));
    }
}
