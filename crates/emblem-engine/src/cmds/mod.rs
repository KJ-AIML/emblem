//! The commands of the browser, by entity. `all()` is what `Registry::build` takes at start and
//! what the `commands-complete` gate (`cargo xtask verify`) checks.
//!
//! A command file builds its specs only through `spec::<C>()`, so the policy of each command
//! (surfaces, access, `available`) is the one its own constants state. There are no commands
//! yet: Task 13 adds `tab`, `tabs`, `window` and `session`, Task 14 `field`, `shield` and
//! `page`, each as one more group here.

use crate::CommandSpec;

/// Every command of this build, in groups; the order of the groups and of the specs in each is
/// the order of `Registry::iter`.
pub fn all() -> Vec<Vec<CommandSpec>> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Registry;

    #[test]
    fn the_groups_build_a_registry() {
        // Whatever the groups hold, they must be a valid registry: no duplicate id, no bad id.
        assert!(Registry::build(all()).is_ok());
    }
}
