//! The default key bindings: a command id, an accelerator and, for a command that needs them,
//! its params. Command ids are `<entity>.<verb>` with a camelCase verb.

/// One shortcut: run command `id` with `params` when `accel` is pressed.
///
/// `accel` is lowercase, joined by `-`: modifiers (`cmd`, `ctrl`, `alt`, `shift`, in that
/// order) then the key. The app turns it into a GPUI key binding.
///
/// `params` is the command's params as JSON text, passed to `Engine::execute` as they are
/// (`None` is `{}`): `cmd-3` is `tab.selectIndex {"index":3}`, `cmd-y` is
/// `page.open {"page":"history"}`. The app's tests check that each one passes its command's
/// params check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyBinding {
    pub id: &'static str,
    pub accel: &'static str,
    pub params: Option<&'static str>,
}

/// A binding without params.
const fn key(id: &'static str, accel: &'static str) -> KeyBinding {
    KeyBinding {
        id,
        accel,
        params: None,
    }
}

/// A binding with params (JSON text).
const fn with(id: &'static str, accel: &'static str, params: &'static str) -> KeyBinding {
    KeyBinding {
        id,
        accel,
        params: Some(params),
    }
}

/// What a window key does. Not a command: it is the window's own business (the find bar is window
/// state, and what it searches for is typed in it), so the engine never sees the key. The
/// searches themselves are the commands `page.find` and `page.findEnd`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowAction {
    /// Open the find bar and put the keyboard in it.
    FindOpen,
    /// Go to the next match.
    FindNext,
    /// Go to the previous match.
    FindPrev,
    /// Paste and Go: open what the clipboard holds in the selected tab, as if it were typed in the
    /// address field and Enter pressed. The window reads the clipboard (the engine does no I/O),
    /// and only on the person's key press or menu click (R7: nothing fills itself). It yields to
    /// typing: in a text input of the app's own the key is a plain paste, and a web page that is
    /// being typed in keeps it (the app decides; see `app::paste_and_go_step`).
    PasteAndGo,
}

/// A shortcut for a `WindowAction`; `accel` is written as in `KeyBinding`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowKey {
    pub action: WindowAction,
    pub accel: &'static str,
}

/// What a standard Mac key does. Not a command either: these are the keys every Mac app has
/// (the edit keys, Hide, Hide Others, Minimize, Close Window, Quit), which AppKit, the page or the
/// window answer, so the engine never sees them. They are in the keymap so that it is the one table
/// of every accelerator the app has: the menu bar shows these keys and the tests check that none
/// is bound twice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemAction {
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    SelectAll,
    /// Hide Emblem (⌘H): every window of the app goes away, the app keeps running.
    Hide,
    /// Hide Others (⌥⌘H): every other app goes away.
    HideOthers,
    /// Minimize the window (⌘M).
    Minimize,
    /// Close Window (⇧⌘W): what the red button does (with one window, that quits).
    CloseWindow,
    Quit,
}

/// A shortcut for a `SystemAction`; `accel` is written as in `KeyBinding`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SystemKey {
    pub action: SystemAction,
    pub accel: &'static str,
}

/// The default bindings (`Keymap::default()`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keymap {
    bindings: Vec<KeyBinding>,
    window_keys: Vec<WindowKey>,
    system_keys: Vec<SystemKey>,
}

/// A `SystemKey`.
const fn system(action: SystemAction, accel: &'static str) -> SystemKey {
    SystemKey { action, accel }
}

impl Default for Keymap {
    fn default() -> Self {
        Keymap {
            system_keys: vec![
                // The edit keys: in a field they edit the field; with a page focused the menu item
                // sends them to the page.
                system(SystemAction::Undo, "cmd-z"),
                system(SystemAction::Redo, "cmd-shift-z"),
                system(SystemAction::Cut, "cmd-x"),
                system(SystemAction::Copy, "cmd-c"),
                system(SystemAction::Paste, "cmd-v"),
                system(SystemAction::SelectAll, "cmd-a"),
                // The app menu's: macOS's own chords, which Emblem's keys (⇧⌘H is the Curtain's)
                // keep clear of.
                system(SystemAction::Hide, "cmd-h"),
                system(SystemAction::HideOthers, "cmd-alt-h"),
                system(SystemAction::Quit, "cmd-q"),
                // The window's: ⌘W closes a tab, so the window is ⇧⌘W (Search's key too).
                system(SystemAction::Minimize, "cmd-m"),
                system(SystemAction::CloseWindow, "cmd-shift-w"),
            ],
            window_keys: vec![
                // Find on page: ⌘F opens the bar, ⌘G and ⇧⌘G go on (Esc and Enter are the bar's own).
                WindowKey {
                    action: WindowAction::FindOpen,
                    accel: "cmd-f",
                },
                WindowKey {
                    action: WindowAction::FindNext,
                    accel: "cmd-g",
                },
                WindowKey {
                    action: WindowAction::FindPrev,
                    accel: "cmd-shift-g",
                },
                // Paste and Go: ⇧⌘V (Search's, and ADR-001 F3's).
                WindowKey {
                    action: WindowAction::PasteAndGo,
                    accel: "cmd-shift-v",
                },
            ],
            bindings: vec![
                key("tab.new", "cmd-t"),
                key("tab.close", "cmd-w"),
                key("tab.reopen", "cmd-shift-t"),
                key("field.focus", "cmd-l"),
                key("tab.newPrivate", "cmd-shift-n"),
                // Nine accelerators, one command: each passes its digit (`cmd-3` selects tab 3,
                // `cmd-9` the last tab: the command's 1-based convention).
                with("tab.selectIndex", "cmd-1", r#"{"index":1}"#),
                with("tab.selectIndex", "cmd-2", r#"{"index":2}"#),
                with("tab.selectIndex", "cmd-3", r#"{"index":3}"#),
                with("tab.selectIndex", "cmd-4", r#"{"index":4}"#),
                with("tab.selectIndex", "cmd-5", r#"{"index":5}"#),
                with("tab.selectIndex", "cmd-6", r#"{"index":6}"#),
                with("tab.selectIndex", "cmd-7", r#"{"index":7}"#),
                with("tab.selectIndex", "cmd-8", r#"{"index":8}"#),
                with("tab.selectIndex", "cmd-9", r#"{"index":9}"#),
                // Spaces (P5): ⌃1 to ⌃9 enter the first nine, as in Search. The same shape as the
                // tab keys, with ⌃ for ⌘. (If the person turned on Mission Control's own ⌃1 to ⌃9,
                // macOS takes these keys first and the menu items stay the way in.)
                with("space.enterIndex", "ctrl-1", r#"{"index":1}"#),
                with("space.enterIndex", "ctrl-2", r#"{"index":2}"#),
                with("space.enterIndex", "ctrl-3", r#"{"index":3}"#),
                with("space.enterIndex", "ctrl-4", r#"{"index":4}"#),
                with("space.enterIndex", "ctrl-5", r#"{"index":5}"#),
                with("space.enterIndex", "ctrl-6", r#"{"index":6}"#),
                with("space.enterIndex", "ctrl-7", r#"{"index":7}"#),
                with("space.enterIndex", "ctrl-8", r#"{"index":8}"#),
                with("space.enterIndex", "ctrl-9", r#"{"index":9}"#),
                // Next and previous tab: ⇧⌘] and ⇧⌘[ (Search's, Safari's; the first of each is the
                // one the menu shows) and ⌃Tab (the design's).
                key("tab.selectNext", "cmd-shift-]"),
                key("tab.selectNext", "ctrl-tab"),
                key("tab.selectPrev", "cmd-shift-["),
                key("tab.selectPrev", "ctrl-shift-tab"),
                key("tab.reload", "cmd-r"),
                // The Tabs menu's: Duplicate Tab ⌘D, Copy Address ⇧⌘C, Copy Clean Link ⌥⇧⌘C (Search's
                // keys; Close Other Tabs has none there either).
                key("tab.duplicate", "cmd-d"),
                key("tab.copyAddress", "cmd-shift-c"),
                key("tab.copyCleanLink", "cmd-alt-shift-c"),
                key("tab.back", "cmd-["),
                key("tab.forward", "cmd-]"),
                key("window.toggleTabsPosition", "cmd-shift-s"),
                // Fold the sidebar away, and bring it back (the window's state, this run only).
                key("window.toggleSidebar", "cmd-s"),
                // Bookmarks: shift-cmd-B adds the selected tab; alt-cmd-B (with the pages, below)
                // shows the bookmarks page.
                key("bookmark.add", "cmd-shift-b"),
                // Reading mode: shift-cmd-R opens the reader tab of the selected page, or closes
                // the reader tab it is in.
                key("reader.toggle", "cmd-shift-r"),
                // Hide anything (the Curtain): shift-cmd-H picks an element of the page to hide for
                // good on that site (again, or Esc, cancels); shift-cmd-U shows what was hidden.
                key("curtain.pick", "cmd-shift-h"),
                key("curtain.list", "cmd-shift-u"),
                // Picture in picture: shift-cmd-P floats the largest playing video of the selected
                // page, or puts the floating one back. Pressed by the person only (R7).
                key("pip.toggle", "cmd-shift-p"),
                // The internal pages: each opens its page's tab, or selects it.
                with("page.open", "cmd-y", r#"{"page":"history"}"#),
                with("page.open", "cmd-shift-j", r#"{"page":"downloads"}"#),
                with("page.open", "cmd-,", r#"{"page":"settings"}"#),
                with("page.open", "cmd-alt-b", r#"{"page":"bookmarks"}"#),
                // Page zoom, Search's keys: ⌘+ (the menu shows it; ⌘= is the same key without the
                // shift, as in every browser), ⌘- and ⌘0.
                with("page.zoom", "cmd-+", r#"{"step":"in"}"#),
                with("page.zoom", "cmd-=", r#"{"step":"in"}"#),
                with("page.zoom", "cmd--", r#"{"step":"out"}"#),
                with("page.zoom", "cmd-0", r#"{"step":"reset"}"#),
            ],
        }
    }
}

impl Keymap {
    /// Every binding, in the order they are listed in the design.
    pub fn bindings(&self) -> &[KeyBinding] {
        &self.bindings
    }

    /// The window's own shortcuts (`WindowAction`), which are not commands.
    pub fn window_keys(&self) -> &[WindowKey] {
        &self.window_keys
    }

    /// The standard Mac keys (`SystemAction`), which are not commands.
    pub fn system_keys(&self) -> &[SystemKey] {
        &self.system_keys
    }

    /// Every accelerator of the app's keymap: the commands', the window's and the Mac's standard
    /// ones, in that order. The one list the no-duplicates check reads.
    pub fn accelerators(&self) -> Vec<&'static str> {
        self.bindings
            .iter()
            .map(|b| b.accel)
            .chain(self.window_keys.iter().map(|k| k.accel))
            .chain(self.system_keys.iter().map(|k| k.accel))
            .collect()
    }

    /// The command an accelerator runs, if it is bound.
    pub fn command_for(&self, accelerator: &str) -> Option<&'static str> {
        self.bindings
            .iter()
            .find(|b| b.accel == accelerator)
            .map(|b| b.id)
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
            .filter(|b| b.id == id)
            .map(|b| b.accel)
            .collect()
    }

    /// The binding of an accelerator.
    fn bound(accelerator: &str) -> KeyBinding {
        *Keymap::default()
            .bindings()
            .iter()
            .find(|b| b.accel == accelerator)
            .unwrap()
    }

    #[test]
    fn default_bindings_match_design() {
        assert_eq!(accel("tab.new"), ["cmd-t"]);
        assert_eq!(accel("tab.close"), ["cmd-w"]);
        assert_eq!(accel("tab.reopen"), ["cmd-shift-t"]);
        assert_eq!(accel("field.focus"), ["cmd-l"]);
        assert_eq!(accel("tab.newPrivate"), ["cmd-shift-n"]);
        // Two keys each: the Mac's (and Search's) ⇧⌘] and ⇧⌘[, which the menu shows, and ⌃Tab.
        assert_eq!(accel("tab.selectNext"), ["cmd-shift-]", "ctrl-tab"]);
        assert_eq!(accel("tab.selectPrev"), ["cmd-shift-[", "ctrl-shift-tab"]);
        assert_eq!(accel("tab.reload"), ["cmd-r"]);
        assert_eq!(accel("tab.back"), ["cmd-["]);
        assert_eq!(accel("tab.forward"), ["cmd-]"]);
        assert_eq!(accel("window.toggleTabsPosition"), ["cmd-shift-s"]);
        assert_eq!(accel("bookmark.add"), ["cmd-shift-b"]);
    }

    #[test]
    fn select_index_is_bound_to_cmd_1_through_9_with_its_index() {
        let expected: Vec<String> = (1..=9).map(|n| format!("cmd-{n}")).collect();
        assert_eq!(accel("tab.selectIndex"), expected);
        for n in 1..=9 {
            let b = bound(&format!("cmd-{n}"));
            let params = format!("{{\"index\":{n}}}");
            assert_eq!((b.id, b.params), ("tab.selectIndex", Some(params.as_str())));
        }
    }

    #[test]
    fn enter_space_is_bound_to_ctrl_1_through_9_with_its_index() {
        // Search's keys for the first nine spaces: ⌃1 to ⌃9 (⌘1 to ⌘9 stay the tabs').
        let expected: Vec<String> = (1..=9).map(|n| format!("ctrl-{n}")).collect();
        assert_eq!(accel("space.enterIndex"), expected);
        for n in 1..=9 {
            let b = bound(&format!("ctrl-{n}"));
            let params = format!("{{\"index\":{n}}}");
            assert_eq!(
                (b.id, b.params),
                ("space.enterIndex", Some(params.as_str()))
            );
        }
        assert_eq!(
            Keymap::default().command_for("ctrl-4"),
            Some("space.enterIndex")
        );
    }

    #[test]
    fn page_open_is_bound_to_each_page() {
        for (accelerator, page) in [
            ("cmd-y", "history"),
            ("cmd-shift-j", "downloads"),
            ("cmd-,", "settings"),
            ("cmd-alt-b", "bookmarks"),
        ] {
            let b = bound(accelerator);
            let params = format!("{{\"page\":\"{page}\"}}");
            assert_eq!(
                (b.id, b.params),
                ("page.open", Some(params.as_str())),
                "{accelerator}"
            );
        }
        assert_eq!(accel("page.open").len(), 4);
    }

    #[test]
    fn only_the_index_page_and_zoom_commands_take_params() {
        for b in Keymap::default().bindings() {
            let takes = matches!(
                b.id,
                "tab.selectIndex" | "space.enterIndex" | "page.open" | "page.zoom"
            );
            assert_eq!(b.params.is_some(), takes, "{}", b.accel);
        }
    }

    #[test]
    fn reading_mode_is_shift_cmd_r() {
        // Safari's key for the reader; no other binding or window key uses it.
        assert_eq!(accel("reader.toggle"), ["cmd-shift-r"]);
        let b = bound("cmd-shift-r");
        assert_eq!((b.id, b.params), ("reader.toggle", None));
        assert_eq!(
            Keymap::default().command_for("cmd-shift-r"),
            Some("reader.toggle")
        );
        assert!(
            Keymap::default()
                .window_keys()
                .iter()
                .all(|k| k.accel != "cmd-shift-r")
        );
    }

    #[test]
    fn hide_anything_is_shift_cmd_h_and_shift_cmd_u() {
        // ⇧⌘H picks, ⇧⌘U lists. Neither is bound to anything else, and neither is a window key
        // (macOS's own ⌘H, Hide, is a different chord).
        assert_eq!(accel("curtain.pick"), ["cmd-shift-h"]);
        assert_eq!(accel("curtain.list"), ["cmd-shift-u"]);
        for accelerator in ["cmd-shift-h", "cmd-shift-u"] {
            let b = bound(accelerator);
            assert_eq!(b.params, None, "{accelerator}");
            assert!(
                Keymap::default()
                    .window_keys()
                    .iter()
                    .all(|k| k.accel != accelerator)
            );
            assert_eq!(
                Keymap::default()
                    .bindings()
                    .iter()
                    .filter(|b| b.accel == accelerator)
                    .count(),
                1
            );
        }
        // Not ⌘H (Hide Emblem), ⌥⌘H (Hide Others) or ⌘U.
        for taken in ["cmd-h", "cmd-alt-h", "cmd-u"] {
            assert_eq!(Keymap::default().command_for(taken), None, "{taken}");
        }
    }

    #[test]
    fn picture_in_picture_is_shift_cmd_p() {
        // ⇧⌘P toggles picture in picture on the selected page. Emblem has no Print or Page Setup,
        // so the chord is free here; no other binding or window key uses it, and it takes no params.
        assert_eq!(accel("pip.toggle"), ["cmd-shift-p"]);
        let b = bound("cmd-shift-p");
        assert_eq!((b.id, b.params), ("pip.toggle", None));
        assert_eq!(
            Keymap::default().command_for("cmd-shift-p"),
            Some("pip.toggle")
        );
        assert_eq!(
            Keymap::default()
                .bindings()
                .iter()
                .filter(|b| b.accel == "cmd-shift-p")
                .count(),
            1
        );
        assert!(
            Keymap::default()
                .window_keys()
                .iter()
                .all(|k| k.accel != "cmd-shift-p")
        );
        // Not ⌘P (Print) either.
        assert_eq!(Keymap::default().command_for("cmd-p"), None);
    }

    #[test]
    fn cmd_s_is_toggle_sidebar() {
        // ⌘S folds and unfolds the sidebar (Zen, Arc and Search all do). Emblem has no Save, so the
        // chord is free; no other binding or window key uses it, and it takes no params. ⇧⌘S stays
        // the move of the tab strip.
        assert_eq!(accel("window.toggleSidebar"), ["cmd-s"]);
        let b = bound("cmd-s");
        assert_eq!((b.id, b.params), ("window.toggleSidebar", None));
        assert_eq!(
            Keymap::default().command_for("cmd-s"),
            Some("window.toggleSidebar")
        );
        assert_eq!(
            Keymap::default()
                .bindings()
                .iter()
                .filter(|b| b.accel == "cmd-s")
                .count(),
            1
        );
        assert!(
            Keymap::default()
                .window_keys()
                .iter()
                .all(|k| k.accel != "cmd-s")
        );
        assert_eq!(accel("window.toggleTabsPosition"), ["cmd-shift-s"]);
    }

    #[test]
    fn exactly_the_designed_bindings_exist() {
        // Twenty-two single bindings, the nine `tab.selectIndex` ones, the nine `space.enterIndex`
        // ones, the four pages and the four zoom keys.
        assert_eq!(Keymap::default().bindings().len(), 22 + 9 + 9 + 4 + 4);
    }

    #[test]
    fn no_accelerator_is_bound_twice() {
        let keymap = Keymap::default();
        assert!(!keymap.bindings().is_empty());
        let accels: BTreeSet<&str> = keymap.bindings().iter().map(|b| b.accel).collect();
        assert_eq!(accels.len(), keymap.bindings().len());
    }

    #[test]
    fn find_has_its_window_keys() {
        let keymap = Keymap::default();
        let key = |action| {
            keymap
                .window_keys()
                .iter()
                .filter(|k| k.action == action)
                .map(|k| k.accel)
                .collect::<Vec<_>>()
        };
        assert_eq!(key(WindowAction::FindOpen), ["cmd-f"]);
        assert_eq!(key(WindowAction::FindNext), ["cmd-g"]);
        assert_eq!(key(WindowAction::FindPrev), ["cmd-shift-g"]);
        assert_eq!(key(WindowAction::PasteAndGo), ["cmd-shift-v"]);
        assert_eq!(keymap.window_keys().len(), 4);
    }

    #[test]
    fn the_zoom_keys_are_searchs_and_take_their_step() {
        // ⌘+ (and ⌘=), ⌘- and ⌘0, as in Search (`view.zoomIn`, `zoomOut`, `actualSize`).
        for (accelerator, step) in [
            ("cmd-+", "in"),
            ("cmd-=", "in"),
            ("cmd--", "out"),
            ("cmd-0", "reset"),
        ] {
            let b = bound(accelerator);
            let params = format!("{{\"step\":\"{step}\"}}");
            assert_eq!(
                (b.id, b.params),
                ("page.zoom", Some(params.as_str())),
                "{accelerator}"
            );
        }
        assert_eq!(accel("page.zoom"), ["cmd-+", "cmd-=", "cmd--", "cmd-0"]);
    }

    #[test]
    fn the_tabs_menu_keys_are_searchs() {
        // Duplicate Tab ⌘D, Copy Address ⇧⌘C, Copy Clean Link ⌥⇧⌘C, Paste and Go ⇧⌘V
        // (`Shortcuts.swift`); Close Other Tabs has no key there. None takes params, and none is
        // bound to anything else.
        assert_eq!(accel("tab.duplicate"), ["cmd-d"]);
        assert_eq!(accel("tab.copyAddress"), ["cmd-shift-c"]);
        assert_eq!(accel("tab.copyCleanLink"), ["cmd-alt-shift-c"]);
        assert!(accel("tab.closeOthers").is_empty());
        for accelerator in ["cmd-d", "cmd-shift-c", "cmd-alt-shift-c"] {
            assert_eq!(bound(accelerator).params, None, "{accelerator}");
        }
        // ⌘C stays Copy (a system key), and ⇧⌘V is the window's, not a command's.
        assert_eq!(Keymap::default().command_for("cmd-c"), None);
        assert_eq!(Keymap::default().command_for("cmd-shift-v"), None);
    }

    #[test]
    fn the_mac_standard_keys_are_the_ones_every_mac_app_has() {
        let keymap = Keymap::default();
        let key = |action| {
            keymap
                .system_keys()
                .iter()
                .filter(|k| k.action == action)
                .map(|k| k.accel)
                .collect::<Vec<_>>()
        };
        assert_eq!(key(SystemAction::Undo), ["cmd-z"]);
        assert_eq!(key(SystemAction::Redo), ["cmd-shift-z"]);
        assert_eq!(key(SystemAction::Cut), ["cmd-x"]);
        assert_eq!(key(SystemAction::Copy), ["cmd-c"]);
        assert_eq!(key(SystemAction::Paste), ["cmd-v"]);
        assert_eq!(key(SystemAction::SelectAll), ["cmd-a"]);
        assert_eq!(key(SystemAction::Hide), ["cmd-h"]);
        assert_eq!(key(SystemAction::HideOthers), ["cmd-alt-h"]);
        assert_eq!(key(SystemAction::Minimize), ["cmd-m"]);
        assert_eq!(key(SystemAction::CloseWindow), ["cmd-shift-w"]);
        assert_eq!(key(SystemAction::Quit), ["cmd-q"]);
        assert_eq!(keymap.system_keys().len(), 11);
    }

    #[test]
    fn close_window_is_shift_cmd_w_and_cmd_w_still_closes_a_tab() {
        // Search's two keys: ⌘W closes the tab, ⇧⌘W the window.
        assert_eq!(accel("tab.close"), ["cmd-w"]);
        assert_eq!(Keymap::default().command_for("cmd-shift-w"), None);
        assert!(
            Keymap::default()
                .system_keys()
                .iter()
                .any(|k| (k.action, k.accel) == (SystemAction::CloseWindow, "cmd-shift-w"))
        );
    }

    #[test]
    fn no_accelerator_is_bound_twice_anywhere_in_the_keymap() {
        // The commands', the window's and the Mac's keys are one table to the menu bar, so one
        // chord must not be two things.
        let keymap = Keymap::default();
        let all = keymap.accelerators();
        assert_eq!(
            all.len(),
            keymap.bindings().len() + keymap.window_keys().len() + keymap.system_keys().len()
        );
        let unique: BTreeSet<&str> = all.iter().copied().collect();
        assert_eq!(unique.len(), all.len(), "{all:?}");
    }

    #[test]
    fn a_window_key_never_shares_an_accelerator_with_a_command() {
        let keymap = Keymap::default();
        for key in keymap.window_keys() {
            assert_eq!(keymap.command_for(key.accel), None, "{}", key.accel);
        }
        let own: BTreeSet<&str> = keymap.window_keys().iter().map(|k| k.accel).collect();
        assert_eq!(own.len(), keymap.window_keys().len());
    }

    #[test]
    fn command_ids_are_entity_dot_camel_case_verb() {
        assert!(!Keymap::default().bindings().is_empty());
        for KeyBinding { id, .. } in Keymap::default().bindings() {
            let (entity, verb) = id.split_once('.').unwrap();
            assert!(!entity.is_empty() && !verb.contains('.'), "{id}");
            assert!(entity.chars().all(|c| c.is_ascii_lowercase()), "{id}");
            assert!(verb.starts_with(|c: char| c.is_ascii_lowercase()), "{id}");
            assert!(verb.chars().all(|c| c.is_ascii_alphanumeric()), "{id}");
        }
    }

    #[test]
    fn accelerators_are_well_formed() {
        const MODIFIERS: [&str; 4] = ["cmd", "ctrl", "alt", "shift"];
        assert!(!Keymap::default().bindings().is_empty());
        let keymap = Keymap::default();
        let window = keymap
            .window_keys()
            .iter()
            .map(|k| (format!("{:?}", k.action), k.accel));
        let system = keymap
            .system_keys()
            .iter()
            .map(|k| (format!("{:?}", k.action), k.accel));
        let commands = keymap.bindings().iter().map(|b| (b.id.to_owned(), b.accel));
        for (id, accel) in commands.chain(window).chain(system) {
            assert_eq!(
                *accel,
                accel.to_lowercase(),
                "{id}: {accel} is not lowercase"
            );
            // The minus key is written `cmd--`: modifiers, a separator and `-` itself.
            let segments: Vec<&str> = match accel.strip_suffix("--") {
                Some(head) => head.split('-').chain(std::iter::once("-")).collect(),
                None => accel.split('-').collect(),
            };
            assert!(
                segments.iter().all(|s| !s.is_empty()),
                "{id}: {accel} has an empty segment"
            );
            let (key, modifiers) = segments.split_last().unwrap();
            assert!(
                !MODIFIERS.contains(key),
                "{id}: {accel} ends in a modifier, not a key"
            );
            // Modifiers appear in the order cmd, ctrl, alt, shift, each at most once.
            let ranks: Vec<usize> = modifiers
                .iter()
                .map(|m| {
                    MODIFIERS
                        .iter()
                        .position(|k| k == m)
                        .unwrap_or_else(|| panic!("{id}: {accel}: {m} is not a modifier"))
                })
                .collect();
            assert!(
                ranks.windows(2).all(|w| w[0] < w[1]),
                "{id}: {accel} modifiers are out of order or repeated"
            );
        }
    }

    #[test]
    fn command_for_looks_up_an_accelerator() {
        let keymap = Keymap::default();
        assert_eq!(keymap.command_for("cmd-t"), Some("tab.new"));
        assert_eq!(keymap.command_for("cmd-7"), Some("tab.selectIndex"));
        assert_eq!(keymap.command_for("cmd-y"), Some("page.open"));
        assert_eq!(keymap.command_for("cmd-z"), None);
    }
}
