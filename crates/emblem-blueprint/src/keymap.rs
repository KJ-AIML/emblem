//! The default key bindings: `(command id, accelerator)` pairs. Command ids are
//! `<entity>.<verb>` with a camelCase verb.

/// Accelerators are lowercase, joined by `-`: modifiers (`cmd`, `ctrl`, `shift`) then the key.
/// The app turns them into GPUI key bindings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keymap {
    bindings: Vec<(&'static str, &'static str)>,
}

impl Default for Keymap {
    fn default() -> Self {
        Keymap {
            bindings: vec![
                ("tab.new", "cmd-t"),
                ("tab.close", "cmd-w"),
                ("tab.reopen", "cmd-shift-t"),
                ("field.focus", "cmd-l"),
                ("tab.newPrivate", "cmd-shift-n"),
                // Nine accelerators, one command: the app passes the index it reads from the
                // accelerator (`cmd-3` selects tab 3).
                ("tab.selectIndex", "cmd-1"),
                ("tab.selectIndex", "cmd-2"),
                ("tab.selectIndex", "cmd-3"),
                ("tab.selectIndex", "cmd-4"),
                ("tab.selectIndex", "cmd-5"),
                ("tab.selectIndex", "cmd-6"),
                ("tab.selectIndex", "cmd-7"),
                ("tab.selectIndex", "cmd-8"),
                ("tab.selectIndex", "cmd-9"),
                ("tab.selectNext", "ctrl-tab"),
                ("tab.selectPrev", "ctrl-shift-tab"),
                ("tab.reload", "cmd-r"),
                ("tab.back", "cmd-["),
                ("tab.forward", "cmd-]"),
                ("window.toggleTabsPosition", "cmd-shift-s"),
            ],
        }
    }
}

impl Keymap {
    /// Every `(command id, accelerator)` pair, in the order they are listed in the design.
    pub fn bindings(&self) -> &[(&'static str, &'static str)] {
        &self.bindings
    }

    /// The command an accelerator runs, if it is bound.
    pub fn command_for(&self, accelerator: &str) -> Option<&'static str> {
        self.bindings
            .iter()
            .find(|(_, a)| *a == accelerator)
            .map(|(id, _)| *id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn accel(id: &str) -> Vec<&'static str> {
        Keymap::default()
            .bindings()
            .iter()
            .filter(|(c, _)| *c == id)
            .map(|(_, a)| *a)
            .collect()
    }

    #[test]
    fn default_bindings_match_design() {
        assert_eq!(accel("tab.new"), ["cmd-t"]);
        assert_eq!(accel("tab.close"), ["cmd-w"]);
        assert_eq!(accel("tab.reopen"), ["cmd-shift-t"]);
        assert_eq!(accel("field.focus"), ["cmd-l"]);
        assert_eq!(accel("tab.newPrivate"), ["cmd-shift-n"]);
        assert_eq!(accel("tab.selectNext"), ["ctrl-tab"]);
        assert_eq!(accel("tab.selectPrev"), ["ctrl-shift-tab"]);
        assert_eq!(accel("tab.reload"), ["cmd-r"]);
        assert_eq!(accel("tab.back"), ["cmd-["]);
        assert_eq!(accel("tab.forward"), ["cmd-]"]);
        assert_eq!(accel("window.toggleTabsPosition"), ["cmd-shift-s"]);
    }

    #[test]
    fn select_index_is_bound_to_cmd_1_through_9() {
        let expected: Vec<String> = (1..=9).map(|n| format!("cmd-{n}")).collect();
        assert_eq!(accel("tab.selectIndex"), expected);
    }

    #[test]
    fn exactly_the_designed_bindings_exist() {
        // Eleven single bindings and the nine `tab.selectIndex` ones.
        assert_eq!(Keymap::default().bindings().len(), 11 + 9);
    }

    #[test]
    fn no_accelerator_is_bound_twice() {
        let keymap = Keymap::default();
        assert!(!keymap.bindings().is_empty());
        let accels: BTreeSet<&str> = keymap.bindings().iter().map(|(_, a)| *a).collect();
        assert_eq!(accels.len(), keymap.bindings().len());
    }

    #[test]
    fn command_ids_are_entity_dot_camel_case_verb() {
        assert!(!Keymap::default().bindings().is_empty());
        for (id, _) in Keymap::default().bindings() {
            let (entity, verb) = id.split_once('.').unwrap();
            assert!(!entity.is_empty() && !verb.contains('.'), "{id}");
            assert!(entity.chars().all(|c| c.is_ascii_lowercase()), "{id}");
            assert!(verb.starts_with(|c: char| c.is_ascii_lowercase()), "{id}");
            assert!(verb.chars().all(|c| c.is_ascii_alphanumeric()), "{id}");
        }
    }

    #[test]
    fn command_for_looks_up_an_accelerator() {
        let keymap = Keymap::default();
        assert_eq!(keymap.command_for("cmd-t"), Some("tab.new"));
        assert_eq!(keymap.command_for("cmd-7"), Some("tab.selectIndex"));
        assert_eq!(keymap.command_for("cmd-z"), None);
    }
}
