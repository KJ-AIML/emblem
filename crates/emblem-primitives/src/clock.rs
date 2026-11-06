//! `Millis` and `Clock`: time as the engine sees it.
//!
//! This crate is pure and never reads the wall clock. The engine asks a `Clock`; the real one
//! lives in the app, and a fake one lives in `emblem-testkit`.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// A count of milliseconds since the Unix epoch (1970-01-01 00:00:00 UTC), as the system clock
/// says. On the wire it is a bare number.
///
/// It is wall-clock time, not a monotonic counter, and it can jump backwards: the person sets the
/// clock, the network time service corrects it, a laptop wakes with a different time. So a
/// reading may be smaller than one taken earlier, and every consumer has to tolerate that. Take
/// the difference of two readings with `saturating_sub` (a negative span counts as no time
/// passed, as `Entry::frecency` does) and never assume that stored values are in order.
///
/// What it buys is a stored value that still means something after a restart: `Entry::last` in
/// the history is written to disk, and it is compared with a later reading of the same clock.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct Millis(pub u64);

/// A source of wall-clock time, in milliseconds since the Unix epoch (`Millis`).
///
/// The real one reads the system clock, so successive readings may go backwards (see `Millis`);
/// a caller must not rely on them only increasing. The fake one in `emblem-testkit` moves only
/// when a test says so.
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

    #[test]
    fn millis_is_a_bare_number_in_serde_and_schema() {
        assert_eq!(serde_json::to_string(&Millis(900_000)).unwrap(), "900000");
        assert_eq!(serde_json::from_str::<Millis>("42").unwrap(), Millis(42));
        // A negative number or a string is not a Millis.
        assert!(serde_json::from_str::<Millis>("-1").is_err());
        assert!(serde_json::from_str::<Millis>(r#""42""#).is_err());
        let schema = schemars::schema_for!(Millis);
        assert_eq!(schema.get("type").and_then(|t| t.as_str()), Some("integer"));
    }
}
