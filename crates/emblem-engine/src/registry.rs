//! `Registry`: every command of the running build, in a stable order (ADR-001 section 5). Built
//! at start from groups (the core commands, then the rest). Ported from `talvyn-mesh`'s
//! `mesh-engine/src/registry.rs`. Two specs are refused at build:
//! - a duplicate id;
//! - an id that is not `<entity>.<verb>`;
//! - a `vault.*` command on the script surface (R3, P4 decision 13: a password command is never
//!   a script's; the `commands-complete` gate builds the registry, so the build fails too).

use std::collections::HashMap;

use crate::Surface;
use crate::spec::CommandSpec;

#[derive(Debug)]
pub struct Registry {
    specs: Vec<CommandSpec>,
    by_id: HashMap<&'static str, usize>,
}

/// Why a registry could not be built. The text is the id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RegistryError {
    #[error("command id `{0}` is registered twice")]
    Duplicate(&'static str),
    /// The id is not `<entity>.<verb>`: one dot, a lower-case entity of letters, a camelCase
    /// verb of letters and digits starting with a lower-case letter, no underscore.
    #[error(
        "command id `{0}` is not `<entity>.<verb>` (one dot, lower-case entity, camelCase verb)"
    )]
    BadId(&'static str),
    /// A `vault.*` command lists `Surface::Script` (R3: vault commands are UI or internal only).
    #[error("command `{0}` is a vault command on the script surface (R3)")]
    VaultOnScript(&'static str),
}

/// `tab.new`, `tabs.memoryPressure`: an entity of lower-case ASCII letters, one dot, and a verb
/// that starts with a lower-case letter and goes on with ASCII letters and digits.
fn is_valid_id(id: &str) -> bool {
    // The first dot splits the id; a second dot lands in the verb, which then fails.
    let Some((entity, verb)) = id.split_once('.') else {
        return false;
    };
    let entity_ok = !entity.is_empty() && entity.chars().all(|c| c.is_ascii_lowercase());
    let verb_ok = verb.starts_with(|c: char| c.is_ascii_lowercase())
        && verb.chars().all(|c| c.is_ascii_alphanumeric());
    entity_ok && verb_ok
}

impl Registry {
    /// Concatenates the groups in input order, so the command list order is stable.
    pub fn build(groups: Vec<Vec<CommandSpec>>) -> Result<Self, RegistryError> {
        let mut specs = Vec::new();
        let mut by_id = HashMap::new();
        for spec in groups.into_iter().flatten() {
            let id = spec.id();
            if !is_valid_id(id) {
                return Err(RegistryError::BadId(id));
            }
            if id.starts_with("vault.") && spec.surfaces().contains(Surface::Script) {
                return Err(RegistryError::VaultOnScript(id));
            }
            if by_id.insert(id, specs.len()).is_some() {
                return Err(RegistryError::Duplicate(id));
            }
            specs.push(spec);
        }
        Ok(Self { specs, by_id })
    }

    pub fn get(&self, id: &str) -> Option<&CommandSpec> {
        self.by_id.get(id).and_then(|i| self.specs.get(*i))
    }

    /// Every command, in registration order.
    pub fn iter(&self) -> impl Iterator<Item = &CommandSpec> {
        self.specs.iter()
    }

    pub fn len(&self) -> usize {
        self.specs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.specs.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fakes::fake_command;
    use crate::spec;

    fake_command!(A, "fake.a");
    fake_command!(B, "fake.b");
    fake_command!(C, "fake.c");
    fake_command!(ADup, "fake.a");

    fn ids(r: &Registry) -> Vec<&'static str> {
        r.iter().map(|s| s.id()).collect()
    }

    #[test]
    fn registry_rejects_duplicate() {
        // Within one group, and across groups.
        assert_eq!(
            Registry::build(vec![vec![spec::<A>(), spec::<B>(), spec::<ADup>()]]).unwrap_err(),
            RegistryError::Duplicate("fake.a")
        );
        assert_eq!(
            Registry::build(vec![
                vec![spec::<A>()],
                vec![spec::<B>()],
                vec![spec::<ADup>()]
            ])
            .unwrap_err(),
            RegistryError::Duplicate("fake.a")
        );
    }

    #[test]
    fn registry_rejects_bad_ids() {
        fake_command!(NoDot, "tab_new");
        fake_command!(TwoDots, "tab.new.x");
        fake_command!(UpperEntity, "Tab.new");
        fake_command!(Empty, "");
        fake_command!(NoEntity, ".new");
        fake_command!(NoVerb, "tab.");
        fake_command!(UpperVerb, "tab.New");
        fake_command!(SnakeVerb, "tab.new_window");
        fake_command!(SnakeEntity, "tab_x.new");
        fake_command!(Dash, "tab.new-window");
        fake_command!(Space, "tab. new");
        fake_command!(Accent, "tab.n\u{e9}w");
        fake_command!(DigitFirst, "tab.1st");
        fake_command!(DigitEntity, "tab1.new");

        for (s, id) in [
            (spec::<NoDot>(), "tab_new"),
            (spec::<TwoDots>(), "tab.new.x"),
            (spec::<UpperEntity>(), "Tab.new"),
            (spec::<Empty>(), ""),
            (spec::<NoEntity>(), ".new"),
            (spec::<NoVerb>(), "tab."),
            (spec::<UpperVerb>(), "tab.New"),
            (spec::<SnakeVerb>(), "tab.new_window"),
            (spec::<SnakeEntity>(), "tab_x.new"),
            (spec::<Dash>(), "tab.new-window"),
            (spec::<Space>(), "tab. new"),
            (spec::<Accent>(), "tab.n\u{e9}w"),
            (spec::<DigitFirst>(), "tab.1st"),
            (spec::<DigitEntity>(), "tab1.new"),
        ] {
            // The good command before it is fine; the bad one is named in the error.
            assert_eq!(
                Registry::build(vec![vec![spec::<A>()], vec![s]]).unwrap_err(),
                RegistryError::BadId(id),
                "{id:?}"
            );
        }
    }

    #[test]
    fn registry_accepts_the_id_shapes_the_browser_uses() {
        fake_command!(TabNew, "tab.new");
        fake_command!(Pressure, "tabs.memoryPressure");
        fake_command!(Crash, "tab.crashForTest");
        fake_command!(Restore, "session.restore");
        fake_command!(Panic, "test.panic");
        fake_command!(Digit, "tab.selectIndex2");
        let r = Registry::build(vec![vec![
            spec::<TabNew>(),
            spec::<Pressure>(),
            spec::<Crash>(),
            spec::<Restore>(),
            spec::<Panic>(),
            spec::<Digit>(),
        ]])
        .unwrap();
        assert_eq!(r.len(), 6);
    }

    #[test]
    fn registry_get_and_iter_follow_registration_order() {
        let r = Registry::build(vec![
            vec![spec::<B>(), spec::<A>()],
            vec![],
            vec![spec::<C>()],
        ])
        .unwrap();
        assert_eq!(ids(&r), ["fake.b", "fake.a", "fake.c"]);
        assert_eq!(r.len(), 3);
        assert!(!r.is_empty());
        for id in ["fake.a", "fake.b", "fake.c"] {
            assert_eq!(r.get(id).map(|s| s.id()), Some(id));
        }
        assert!(r.get("fake.zzz").is_none());
        assert!(r.get("").is_none());
        // `get` does not match a prefix or another case.
        assert!(r.get("fake").is_none());
        assert!(r.get("Fake.a").is_none());
    }

    #[test]
    fn an_empty_registry_builds() {
        let r = Registry::build(Vec::new()).unwrap();
        assert!(r.is_empty());
        assert_eq!(r.len(), 0);
        assert_eq!(r.iter().count(), 0);
        assert!(r.get("fake.a").is_none());
        assert!(Registry::build(vec![vec![], vec![]]).unwrap().is_empty());
    }

    /// A test-only vault command on `surfaces`.
    macro_rules! vault_command {
        ($name:ident, $id:literal, $surfaces:expr) => {
            struct $name;
            impl crate::Command for $name {
                const ID: &'static str = $id;
                const KIND: crate::Kind = crate::Kind::Action;
                const ACCESS: crate::Access = crate::Access::Open;
                const SURFACES: crate::Surfaces = $surfaces;
                type Params = ();
                type Output = ();
                fn examples() -> Vec<crate::Example<()>> {
                    vec![crate::Example::ok((), "")]
                }
                fn run(
                    _: &mut crate::Ctx<'_>,
                    _: (),
                ) -> Result<crate::Outcome<()>, crate::CmdError> {
                    Ok(crate::Outcome::Ready(()))
                }
            }
        };
    }

    #[test]
    fn registry_refuses_a_vault_command_on_the_script_surface() {
        use crate::Surfaces;
        vault_command!(OnScript, "vault.leak", Surfaces::SCRIPT);
        vault_command!(
            UiAndScript,
            "vault.leakToo",
            Surfaces::UI.union(Surfaces::SCRIPT)
        );
        vault_command!(OnUi, "vault.fine", Surfaces::UI);
        vault_command!(OnInternal, "vault.fineToo", Surfaces::INTERNAL);
        // Not a vault command: the script surface is the command's own business.
        vault_command!(Vaulted, "vaults.leak", Surfaces::SCRIPT);
        assert_eq!(
            Registry::build(vec![vec![spec::<OnUi>()], vec![spec::<OnScript>()]]).unwrap_err(),
            RegistryError::VaultOnScript("vault.leak")
        );
        assert_eq!(
            Registry::build(vec![vec![spec::<UiAndScript>()]]).unwrap_err(),
            RegistryError::VaultOnScript("vault.leakToo")
        );
        let r = Registry::build(vec![vec![
            spec::<OnUi>(),
            spec::<OnInternal>(),
            spec::<Vaulted>(),
        ]])
        .unwrap();
        assert_eq!(r.len(), 3);
        let text = RegistryError::VaultOnScript("vault.leak").to_string();
        assert!(
            text.contains("`vault.leak`") && text.contains("R3"),
            "{text}"
        );
    }

    #[test]
    fn registry_errors_say_which_id() {
        let dup = RegistryError::Duplicate("fake.a").to_string();
        assert!(dup.contains("`fake.a`") && dup.contains("twice"), "{dup}");
        let bad = RegistryError::BadId("tab_new").to_string();
        assert!(bad.contains("`tab_new`"), "{bad}");
    }
}
