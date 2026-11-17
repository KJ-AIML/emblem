//! Profile commands: `profile.new`, `profile.rename`, `profile.switch` and `profile.delete` (P5).
//!
//! The ids and params are the contract of the plan (`docs/emblem/2026-11-17-emblem-p5-spaces-profiles-plan.md`,
//! "Engine commands"); S3 writes them, all on `Surfaces::UI | SCRIPT` and gated by `flags.spaces`
//! in `available`. This module is empty until then.

use crate::CommandSpec;

pub(super) fn all() -> Vec<CommandSpec> {
    Vec::new() // S3 implements
}

#[cfg(test)]
mod tests {
    #[test]
    fn there_are_no_profile_commands_until_s3() {
        assert!(super::all().is_empty());
    }
}
