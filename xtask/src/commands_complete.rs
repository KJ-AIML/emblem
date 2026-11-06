//! `commands-complete` (ADR-001 section 5): every command of the registry has its spec, its
//! tests and its surfaces. The registry does not exist before Task 12, so the gate is a row in the
//! table that passes with a reason. Task 12 replaces `gate` with the real check (as Mesh does:
//! the rules live in the testkit and the gate runs that test).

use crate::verify::Outcome;

/// Skipped, and passing: nothing to check yet.
pub fn gate() -> Outcome {
    Outcome::Skipped("until Task 12".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_gate_is_skipped_until_task_12_and_passes() {
        let o = gate();
        assert_eq!(o, Outcome::Skipped("until Task 12".into()));
        assert!(o.passed());
        assert_eq!(
            o.line("commands-complete"),
            "commands-complete skipped: until Task 12"
        );
    }
}
