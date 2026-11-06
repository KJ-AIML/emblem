//! `Millis` and `Clock`: time as the engine sees it.
//!
//! This crate is pure and never reads the wall clock. The engine asks a `Clock`; the real one
//! lives in the app, and a fake one lives in `emblem-testkit`.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// A count of milliseconds on a monotonic clock. It only goes up, and it has no meaning as a
/// date: only the difference between two readings of the same clock does. On the wire it is a
/// bare number.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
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
