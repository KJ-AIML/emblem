//! Space commands: `space.new`, `space.rename`, `space.setIcon`, `space.move`, `space.delete`,
//! `space.enter`, `space.enterIndex`, `space.next`, `space.prev` and `tab.moveToSpace` (P5).
//!
//! The ids and params are the contract of the plan (`docs/emblem/2026-11-17-emblem-p5-spaces-profiles-plan.md`,
//! "Engine commands"); S1 writes them, all on `Surfaces::UI | SCRIPT` and gated by `flags.spaces`
//! in `available`. This module is empty until then.

use crate::CommandSpec;

pub(super) fn all() -> Vec<CommandSpec> {
    Vec::new() // S1 implements
}

#[cfg(test)]
mod tests {
    #[test]
    fn there_are_no_space_commands_until_s1() {
        assert!(super::all().is_empty());
    }
}
