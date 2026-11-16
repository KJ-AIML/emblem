//! The menu bar, as a Mac app has it, and what its standard items do.
//!
//! The menus are data (`menus()`): GPUI builds the NSMenu from them (`set_menus`), and takes each
//! item's shortcut from the key binding of its action, so the shortcuts come from the one key
//! table (`emblem_blueprint::Keymap`): commands, the window's keys and the Mac's standard keys.
//! The tests read the same data: every shortcut is a menu item and every menu item that has no
//! shortcut says why, and no chord is bound twice.
//!
//! - **Emblem**: About, Check for Updates…, Settings…, Services (AppKit fills it), Hide Emblem
//!   ⌘H, Hide Others ⌥⌘H, Show All, Quit Emblem ⌘Q.
//! - **File**, **Edit**, **View**, **History**, **Bookmarks**, **Tabs**: Emblem's commands.
//! - **Window**: Minimize ⌘M, Zoom, Bring All to Front. GPUI names a menu called "Window" as
//!   `NSApp.windowsMenu`, so AppKit appends the list of windows.
//! - **Help**: nothing of its own. `emblem_sys_mac::set_help_menu` names it `NSApp.helpMenu`, so
//!   AppKit gives it its search field, which finds any menu item of the app.
//!
//! The standard items are GPUI actions with no command behind them (the engine never sees them):
//! `About` is AppKit's about panel, `Hide`, `HideOthers` and `ShowAll` are GPUI's own calls
//! (`App::hide`, `hide_other_apps`, `unhide_other_apps`), `Minimize`, `Zoom` and `BringAllToFront`
//! act on the browser window, `CloseWindow` does what the red button does. Each handler runs under
//! `trampoline::guard` (R5).

use emblem_blueprint::{Keymap, SystemAction};
use emblem_sys_mac::{AboutInfo, trampoline};
use gpui::{App, Menu, MenuItem, OsAction, SystemMenuType, WindowHandle, actions};

use crate::app::{
    Browser, CURTAIN_PICK, EditCopy, EditCut, EditPaste, EditRedo, EditSelectAll, EditUndo,
    FindNext, FindOpen, FindPrev, PIP_TOGGLE, PasteAndGo, PasteAndGoMenu, Quit, READER_TOGGLE,
    RunCommand, UPDATE_CHECK_NOW,
};
use crate::ui::window::WindowView;

// The standard Mac items that are not commands. `Quit` and the edit actions are in `app`, where
// the fields use them.
actions!(
    emblem,
    [
        About,
        Hide,
        HideOthers,
        ShowAll,
        Minimize,
        Zoom,
        BringAllToFront,
        CloseWindow,
        TogglePin
    ]
);

/// The name of the menu GPUI hands to AppKit as `NSApp.windowsMenu` (it looks for this exact name).
pub const WINDOW_MENU: &str = "Window";

/// The name of the menu that becomes `NSApp.helpMenu` (`emblem_sys_mac::set_help_menu`).
pub const HELP_MENU: &str = "Help";

/// The text under the name in the About panel (`about_credits.txt`): what Emblem is, what it owes
/// the Search browser, and Search's MIT notice itself (the copyright line and the whole permission
/// notice), so it travels in the app: the bundle does not ship `THIRD_PARTY_NOTICES.md`. A test
/// compares it, word for word, with that file's "Search" section.
pub const ABOUT_CREDITS: &str = include_str!("about_credits.txt");

/// What the About panel is given.
pub fn about_info() -> AboutInfo<'static> {
    AboutInfo {
        name: "Emblem",
        unbundled_version: env!("CARGO_PKG_VERSION"),
        credits: ABOUT_CREDITS,
    }
}

/// The Mac's standard keys (`Keymap::system_keys`) as GPUI actions.
pub fn system_actions(keymap: &Keymap) -> Vec<(&'static str, Box<dyn gpui::Action>)> {
    keymap
        .system_keys()
        .iter()
        .map(|key| {
            let action: Box<dyn gpui::Action> = match key.action {
                SystemAction::Undo => Box::new(EditUndo),
                SystemAction::Redo => Box::new(EditRedo),
                SystemAction::Cut => Box::new(EditCut),
                SystemAction::Copy => Box::new(EditCopy),
                SystemAction::Paste => Box::new(EditPaste),
                SystemAction::SelectAll => Box::new(EditSelectAll),
                SystemAction::Hide => Box::new(Hide),
                SystemAction::HideOthers => Box::new(HideOthers),
                SystemAction::Minimize => Box::new(Minimize),
                SystemAction::CloseWindow => Box::new(CloseWindow),
                SystemAction::Quit => Box::new(Quit),
            };
            (key.accel, action)
        })
        .collect()
}

/// Registers what the standard items do. `Quit` and the edit items are `app`'s.
pub fn install_handlers(browser: &gpui::Entity<Browser>, cx: &mut App) {
    cx.on_action(|_: &About, _: &mut App| {
        trampoline::guard(|| {
            emblem_sys_mac::show_about(&about_info());
        });
    });
    cx.on_action(|_: &Hide, cx: &mut App| {
        trampoline::guard(|| cx.hide());
    });
    cx.on_action(|_: &HideOthers, cx: &mut App| {
        trampoline::guard(|| cx.hide_other_apps());
    });
    cx.on_action(|_: &ShowAll, cx: &mut App| {
        trampoline::guard(|| cx.unhide_other_apps());
    });
    cx.on_action(|_: &Minimize, cx: &mut App| {
        trampoline::guard(|| on_main_window(cx, |window| window.minimize_window()));
    });
    cx.on_action(|_: &Zoom, cx: &mut App| {
        trampoline::guard(|| on_main_window(cx, |window| window.zoom_window()));
    });
    cx.on_action(|_: &BringAllToFront, cx: &mut App| {
        trampoline::guard(|| {
            cx.activate(true);
            on_main_window(cx, |window| window.activate_window());
        });
    });
    // The red button's path: Emblem has one window, and closing it quits (`Browser::quit` writes
    // what is pending first).
    let closer = browser.clone();
    cx.on_action(move |_: &CloseWindow, cx: &mut App| {
        trampoline::guard(|| Browser::quit(&closer, cx));
    });
    // `TogglePin` is the window's (`WindowView::render` listens for it while a tab is selected), so
    // GPUI greys the menu item when none is.
}

/// Runs `f` on the browser's window (the suggestions and the sidebar's peek are windows too, and
/// may be the active one). An action runs while GPUI is updating the window the key or the menu
/// reached, and a window cannot be updated again inside its own update (the call would fail
/// without a word), so it is done at the end of the turn, `defer`red.
fn on_main_window(cx: &mut App, f: impl FnOnce(&mut gpui::Window) + 'static) {
    let Some(main) = main_window(cx) else {
        return;
    };
    cx.defer(move |cx| {
        trampoline::guard(|| {
            let _gone = main.update(cx, |_, window, _| f(window));
        });
    });
}

fn main_window(cx: &App) -> Option<WindowHandle<WindowView>> {
    cx.windows()
        .into_iter()
        .find_map(|w| w.downcast::<WindowView>())
}

fn command(name: &'static str, id: &'static str) -> MenuItem {
    MenuItem::action(name, RunCommand::new(id))
}

/// A menu item for the keymap's binding at `accelerator`, so the item runs exactly what the
/// shortcut does (and the menu shows the shortcut). An accelerator the keymap does not bind
/// gives an item that runs `id` with no params, which `every_menu_command_is_known` catches.
fn bound(name: &'static str, id: &'static str, accelerator: &str) -> MenuItem {
    let params = Keymap::default()
        .bindings()
        .iter()
        .find(|b| b.id == id && b.accel == accelerator)
        .and_then(|b| b.params);
    MenuItem::action(name, RunCommand { id, params })
}

fn tab_number(name: &'static str, n: u8) -> MenuItem {
    bound(name, "tab.selectIndex", &format!("cmd-{n}"))
}

/// The menu bar. Every keymap shortcut is also a menu item (ADR-001), and the edit items are
/// `OsAction`s so a focused page gets them.
pub fn menus() -> Vec<Menu> {
    vec![
        Menu::new("Emblem").items([
            MenuItem::action("About Emblem", About),
            command("Check for Updates\u{2026}", UPDATE_CHECK_NOW),
            MenuItem::separator(),
            bound("Settings\u{2026}", "page.open", "cmd-,"),
            MenuItem::separator(),
            MenuItem::os_submenu("Services", SystemMenuType::Services),
            MenuItem::separator(),
            MenuItem::action("Hide Emblem", Hide),
            MenuItem::action("Hide Others", HideOthers),
            MenuItem::action("Show All", ShowAll),
            MenuItem::separator(),
            MenuItem::action("Quit Emblem", Quit),
        ]),
        Menu::new("File").items([
            command("New Tab", "tab.new"),
            command("New Private Tab", "tab.newPrivate"),
            command("Reopen Closed Tab", "tab.reopen"),
            MenuItem::separator(),
            command("Close Tab", "tab.close"),
            MenuItem::action("Close Window", CloseWindow),
        ]),
        Menu::new("Edit").items([
            MenuItem::os_action("Undo", EditUndo, OsAction::Undo),
            MenuItem::os_action("Redo", EditRedo, OsAction::Redo),
            MenuItem::separator(),
            MenuItem::os_action("Cut", EditCut, OsAction::Cut),
            MenuItem::os_action("Copy", EditCopy, OsAction::Copy),
            MenuItem::os_action("Paste", EditPaste, OsAction::Paste),
            MenuItem::os_action("Select All", EditSelectAll, OsAction::SelectAll),
            MenuItem::separator(),
            command("Copy Clean Link", "tab.copyCleanLink"),
            MenuItem::separator(),
            MenuItem::action("Find\u{2026}", FindOpen),
            MenuItem::action("Find Next", FindNext),
            MenuItem::action("Find Previous", FindPrev),
        ]),
        Menu::new("View").items([
            command("Reload Page", "tab.reload"),
            bound("Show Reader", READER_TOGGLE, "cmd-shift-r"),
            bound("Picture in Picture", PIP_TOGGLE, "cmd-shift-p"),
            MenuItem::separator(),
            bound("Zoom In", "page.zoom", "cmd-+"),
            bound("Zoom Out", "page.zoom", "cmd--"),
            bound("Actual Size", "page.zoom", "cmd-0"),
            MenuItem::separator(),
            bound("Hide Part of the Page\u{2026}", CURTAIN_PICK, "cmd-shift-h"),
            bound("Show What I Hid", "curtain.list", "cmd-shift-u"),
            MenuItem::separator(),
            bound("Show or Hide Sidebar", "window.toggleSidebar", "cmd-s"),
            command("Move Tabs to the Side or Top", "window.toggleTabsPosition"),
            MenuItem::separator(),
            bound("Show Downloads", "page.open", "cmd-shift-j"),
        ]),
        Menu::new("History").items([
            command("Back", "tab.back"),
            command("Forward", "tab.forward"),
            MenuItem::separator(),
            bound("Show All History", "page.open", "cmd-y"),
        ]),
        Menu::new("Bookmarks").items([
            bound("Add Bookmark", "bookmark.add", "cmd-shift-b"),
            MenuItem::separator(),
            bound("Show Bookmarks", "page.open", "cmd-alt-b"),
        ]),
        Menu::new("Tabs").items([
            command("Open Location\u{2026}", "field.focus"),
            MenuItem::separator(),
            command("Next Tab", "tab.selectNext"),
            command("Previous Tab", "tab.selectPrev"),
            MenuItem::separator(),
            tab_number("Tab 1", 1),
            tab_number("Tab 2", 2),
            tab_number("Tab 3", 3),
            tab_number("Tab 4", 4),
            tab_number("Tab 5", 5),
            tab_number("Tab 6", 6),
            tab_number("Tab 7", 7),
            tab_number("Tab 8", 8),
            tab_number("Last Tab", 9),
            MenuItem::separator(),
            MenuItem::action("Pin or Unpin Tab", TogglePin),
            command("Duplicate Tab", "tab.duplicate"),
            command("Copy Address", "tab.copyAddress"),
            MenuItem::action("Paste and Go", PasteAndGoMenu),
            MenuItem::separator(),
            command("Close Other Tabs", "tab.closeOthers"),
        ]),
        Menu::new(WINDOW_MENU).items([
            MenuItem::action("Minimize", Minimize),
            MenuItem::action("Zoom", Zoom),
            MenuItem::separator(),
            MenuItem::action("Bring All to Front", BringAllToFront),
        ]),
        // AppKit fills it: the search field (`set_help_menu`).
        Menu::new(HELP_MENU),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{global_bindings, pin_toggle_params};
    use emblem_domain::Tab;
    use emblem_engine::{Registry, cmds};
    use emblem_primitives::{Millis, TabId};
    use serde_json::json;

    /// How a menu reads: its items' names, `-` for a separator, `>Name` for a submenu the system
    /// fills.
    fn lines(menu: &Menu) -> Vec<String> {
        menu.items
            .iter()
            .map(|item| match item {
                MenuItem::Separator => "-".to_owned(),
                MenuItem::Submenu(sub) => format!(">{}", sub.name),
                MenuItem::SystemMenu(os) => format!(">{}", os.name),
                MenuItem::Action { name, .. } => name.to_string(),
            })
            .collect()
    }

    fn menu_named(name: &str) -> Menu {
        menus()
            .into_iter()
            .find(|m| m.name == name)
            .unwrap_or_else(|| panic!("no {name} menu"))
    }

    /// The items that run an action, as (menu, name, action).
    fn action_items() -> Vec<(String, String, Box<dyn gpui::Action>)> {
        let mut found = Vec::new();
        for menu in menus() {
            for item in menu.items {
                if let MenuItem::Action { name, action, .. } = item {
                    found.push((menu.name.to_string(), name.to_string(), action));
                }
            }
        }
        found
    }

    /// The action a chord's menu item runs: the same, except Paste and Go, whose chord asks the
    /// page first and whose menu item (`PasteAndGoMenu`) does not.
    fn menu_form(action: Box<dyn gpui::Action>) -> Box<dyn gpui::Action> {
        if action.partial_eq(&PasteAndGo) {
            Box::new(PasteAndGoMenu)
        } else {
            action
        }
    }

    /// The menu items that have no shortcut, and why. Anything else without one is a mistake.
    fn unkeyed_by_design() -> Vec<Box<dyn gpui::Action>> {
        vec![
            // macOS apps leave Check for Updates… unbound, and an update is never installed by a
            // key press mid-session.
            Box::new(RunCommand::new(UPDATE_CHECK_NOW)),
            // The standard app and window items macOS leaves unbound.
            Box::new(About),
            Box::new(ShowAll),
            Box::new(Zoom),
            Box::new(BringAllToFront),
            // Search has no key for pinning, or for Close Other Tabs, either.
            Box::new(TogglePin),
            Box::new(RunCommand::new("tab.closeOthers")),
        ]
    }

    #[test]
    fn the_app_menu_has_exactly_the_standard_entries_in_order() {
        assert_eq!(
            lines(&menu_named("Emblem")),
            [
                "About Emblem",
                "Check for Updates\u{2026}",
                "-",
                "Settings\u{2026}",
                "-",
                ">Services",
                "-",
                "Hide Emblem",
                "Hide Others",
                "Show All",
                "-",
                "Quit Emblem",
            ]
        );
    }

    #[test]
    fn the_app_menu_is_the_first_and_the_menus_come_in_this_order() {
        let names: Vec<String> = menus().iter().map(|m| m.name.to_string()).collect();
        assert_eq!(
            names,
            [
                "Emblem",
                "File",
                "Edit",
                "View",
                "History",
                "Bookmarks",
                "Tabs",
                "Window",
                "Help"
            ]
        );
    }

    #[test]
    fn services_is_the_system_menu_appkit_fills() {
        let items = menu_named("Emblem").items;
        let services = items
            .iter()
            .find_map(|i| match i {
                MenuItem::SystemMenu(os) => Some(os),
                _ => None,
            })
            .unwrap();
        assert_eq!(services.name, "Services");
        assert!(services.menu_type == SystemMenuType::Services);
    }

    #[test]
    fn the_window_menu_has_minimize_zoom_and_bring_all_to_front() {
        // GPUI hands the menu with this exact name to AppKit as the windows menu, which then adds
        // the list of windows.
        assert_eq!(WINDOW_MENU, "Window");
        assert_eq!(
            lines(&menu_named(WINDOW_MENU)),
            ["Minimize", "Zoom", "-", "Bring All to Front"]
        );
    }

    #[test]
    fn the_help_menu_is_named_for_appkit_and_has_no_items_of_its_own() {
        // `set_help_menu` finds it by this title; AppKit puts the search field in it.
        assert_eq!(HELP_MENU, "Help");
        assert!(menu_named(HELP_MENU).items.is_empty());
    }

    #[test]
    fn the_file_menu_closes_the_tab_then_the_window() {
        let file = lines(&menu_named("File"));
        assert_eq!(
            file,
            [
                "New Tab",
                "New Private Tab",
                "Reopen Closed Tab",
                "-",
                "Close Tab",
                "Close Window"
            ]
        );
    }

    #[test]
    fn the_tabs_menu_pins_and_unpins_the_selected_tab() {
        let tabs = menu_named("Tabs");
        assert!(lines(&tabs).iter().any(|l| l == "Pin or Unpin Tab"));
        let found: Vec<_> = action_items()
            .into_iter()
            .filter(|(_, _, a)| a.partial_eq(&TogglePin))
            .map(|(menu, name, _)| (menu, name))
            .collect();
        assert_eq!(found, [("Tabs".to_owned(), "Pin or Unpin Tab".to_owned())]);
    }

    #[test]
    fn the_tabs_menu_has_what_search_has_for_a_tab() {
        let tabs = lines(&menu_named("Tabs"));
        let tail: Vec<&str> = tabs
            .iter()
            .rev()
            .take(7)
            .rev()
            .map(String::as_str)
            .collect();
        assert_eq!(
            tail,
            [
                "-",
                "Pin or Unpin Tab",
                "Duplicate Tab",
                "Copy Address",
                "Paste and Go",
                "-",
                "Close Other Tabs"
            ]
        );
        // Copy Clean Link is Search's Edit menu item, after the pasteboard group.
        let edit = lines(&menu_named("Edit"));
        let at = edit.iter().position(|l| l == "Copy Clean Link").unwrap();
        assert_eq!(edit[at - 2], "Select All");
        // Each runs the command its name says, with the key the keymap gives it.
        let keymap = Keymap::default();
        for (name, id, key) in [
            ("Duplicate Tab", "tab.duplicate", Some("cmd-d")),
            ("Copy Address", "tab.copyAddress", Some("cmd-shift-c")),
            (
                "Copy Clean Link",
                "tab.copyCleanLink",
                Some("cmd-alt-shift-c"),
            ),
            ("Close Other Tabs", "tab.closeOthers", None),
        ] {
            let item = action_items()
                .into_iter()
                .find(|(_, n, _)| n == name)
                .unwrap_or_else(|| panic!("no {name}"));
            assert!(item.2.partial_eq(&RunCommand::new(id)), "{name}");
            let keys: Vec<&str> = keymap
                .bindings()
                .iter()
                .filter(|b| b.id == id)
                .map(|b| b.accel)
                .collect();
            assert_eq!(keys.first().copied(), key, "{name}");
        }
        // Paste and Go is the window's own action (it reads the clipboard), on ⇧⌘V.
        let paste = action_items()
            .into_iter()
            .find(|(_, n, _)| n == "Paste and Go")
            .unwrap();
        // The item has an action of its own (it does not ask the page: a person who clicks a menu
        // item is not typing into a page); the chord is the guarded `PasteAndGo`.
        assert!(paste.2.partial_eq(&PasteAndGoMenu));
        assert!(
            global_bindings(&keymap)
                .iter()
                .any(|(accelerator, a)| *accelerator == "cmd-shift-v" && a.partial_eq(&PasteAndGo))
        );
    }

    #[test]
    fn the_view_menu_zooms_with_searchs_keys() {
        let view = lines(&menu_named("View"));
        let at = view.iter().position(|l| l == "Zoom In").unwrap();
        assert_eq!(view[at..at + 3], ["Zoom In", "Zoom Out", "Actual Size"]);
        let found: Vec<(String, serde_json::Value)> = action_items()
            .into_iter()
            .filter_map(|(_, name, action)| {
                action
                    .as_any()
                    .downcast_ref::<RunCommand>()
                    .filter(|c| c.id == "page.zoom")
                    .map(|c| (name, c.params()))
            })
            .collect();
        assert_eq!(
            found,
            [
                ("Zoom In".to_owned(), json!({ "step": "in" })),
                ("Zoom Out".to_owned(), json!({ "step": "out" })),
                ("Actual Size".to_owned(), json!({ "step": "reset" })),
            ]
        );
        // ⌘0 is the one key of Actual Size, and ⌘+ is the first of Zoom In (the one the menu shows).
        let keys = |step: &str| -> Vec<&'static str> {
            crate::app::keymap_commands(&Keymap::default())
                .into_iter()
                .filter(|(_, c)| c.id == "page.zoom" && c.params()["step"] == step)
                .map(|(a, _)| a)
                .collect()
        };
        assert_eq!(keys("reset"), ["cmd-0"]);
        assert_eq!(keys("out"), ["cmd--"]);
        assert_eq!(keys("in"), ["cmd-+", "cmd-="]);
    }

    /// The four edit items are `OsAction`s: a focused field handles them itself, and with a page
    /// focused AppKit sends `cut:`, `copy:`, `paste:` and `selectAll:` down the responder chain, so
    /// no `on_action` of the app's is for them.
    const HANDLED_BY_THE_OS: [&str; 4] = [
        "emblem::EditCut",
        "emblem::EditCopy",
        "emblem::EditPaste",
        "emblem::EditSelectAll",
    ];

    #[test]
    fn every_menu_action_has_a_handler_or_gpui_would_grey_it() {
        // GPUI enables a menu item only when some listener takes its action
        // (`App::is_action_available`), so a handler deleted from the source leaves a dead,
        // greyed item that no table test sees. The sources that register listeners are read for
        // each action's `&Action,` closure parameter (a command is `RunCommand`'s, one handler).
        let sources = [
            include_str!("app.rs"),
            include_str!("menu.rs"),
            include_str!("ui/window.rs"),
        ];
        let mut names: Vec<String> = action_items()
            .into_iter()
            .map(|(_, _, a)| a.name().to_owned())
            .collect();
        names.sort();
        names.dedup();
        assert!(names.len() > 15, "{names:?}");
        for name in names {
            if HANDLED_BY_THE_OS.contains(&name.as_str()) {
                continue;
            }
            let short = name.rsplit("::").next().unwrap();
            let needle = format!("{short},");
            let listeners: usize = sources
                .iter()
                .map(|source| {
                    source
                        .lines()
                        .filter(|line| {
                            (line.contains(&format!("&{needle}"))
                                || line.contains(&format!("::{needle}")))
                                && !line.trim_start().starts_with("//")
                        })
                        .count()
                })
                .sum();
            // Counted over the real listeners: this test's own needle is a format string, so it is
            // not counted as one.
            assert!(listeners >= 1, "no listener takes {name}");
        }
    }

    #[test]
    fn every_shortcut_is_a_menu_item() {
        let items = action_items();
        for (accelerator, action) in global_bindings(&Keymap::default()) {
            let action = menu_form(action);
            assert!(
                items.iter().any(|(_, _, a)| a.partial_eq(action.as_ref())),
                "{accelerator} ({}) has no menu item",
                action.name()
            );
        }
    }

    #[test]
    fn every_menu_item_has_a_shortcut_or_is_one_that_has_none_by_design() {
        let bindings = global_bindings(&Keymap::default());
        let unkeyed = unkeyed_by_design();
        for (menu, name, action) in action_items() {
            let keyed = bindings
                .iter()
                .any(|(_, bound)| menu_form(bound.boxed_clone()).partial_eq(action.as_ref()));
            let by_design = unkeyed.iter().any(|a| a.partial_eq(action.as_ref()));
            assert!(
                keyed != by_design,
                "{menu} > {name}: keyed {keyed}, listed as having none {by_design}"
            );
        }
    }

    #[test]
    fn no_chord_is_bound_twice_across_the_menus() {
        let bindings = global_bindings(&Keymap::default());
        let mut chords: Vec<&str> = bindings
            .iter()
            .map(|(accelerator, _)| *accelerator)
            .collect();
        let all = chords.len();
        chords.sort_unstable();
        chords.dedup();
        assert_eq!(chords.len(), all);
    }

    #[test]
    fn next_and_previous_tab_show_the_mac_chords_and_keep_control_tab() {
        let bindings = global_bindings(&Keymap::default());
        let chords = |id: &'static str| -> Vec<&str> {
            bindings
                .iter()
                .filter(|(_, a)| a.partial_eq(&RunCommand::new(id)))
                .map(|(accelerator, _)| *accelerator)
                .collect()
        };
        // The first chord is the one GPUI writes beside the menu item.
        assert_eq!(chords("tab.selectNext"), ["cmd-shift-]", "ctrl-tab"]);
        assert_eq!(chords("tab.selectPrev"), ["cmd-shift-[", "ctrl-shift-tab"]);
    }

    #[test]
    fn the_standard_keys_run_the_standard_actions() {
        let actions = system_actions(&Keymap::default());
        assert_eq!(actions.len(), Keymap::default().system_keys().len());
        let named: Vec<(&str, &str)> = actions
            .iter()
            .map(|(accelerator, action)| (*accelerator, action.name()))
            .collect();
        for expected in [
            ("cmd-h", "emblem::Hide"),
            ("cmd-alt-h", "emblem::HideOthers"),
            ("cmd-m", "emblem::Minimize"),
            ("cmd-shift-w", "emblem::CloseWindow"),
            ("cmd-q", "emblem::Quit"),
            ("cmd-z", "emblem::EditUndo"),
            ("cmd-shift-z", "emblem::EditRedo"),
            ("cmd-x", "emblem::EditCut"),
            ("cmd-c", "emblem::EditCopy"),
            ("cmd-v", "emblem::EditPaste"),
            ("cmd-a", "emblem::EditSelectAll"),
        ] {
            assert!(named.contains(&expected), "{expected:?} in {named:?}");
        }
        for (accelerator, _) in &actions {
            assert!(
                gpui::Keystroke::parse(accelerator).is_ok(),
                "{accelerator} is not a GPUI keystroke"
            );
        }
    }

    /// A text with its runs of white space made one space, so a hard-wrapped notice and the same
    /// words in paragraphs compare equal.
    fn words(text: &str) -> String {
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    /// The MIT notice of Search as `THIRD_PARTY_NOTICES.md` keeps it: the indented block of its
    /// "Search" section, from "MIT License" to the end of the warranty paragraph.
    fn search_notice() -> String {
        let notices = include_str!("../../../THIRD_PARTY_NOTICES.md");
        let section = notices
            .split("## Search")
            .nth(1)
            .and_then(|rest| rest.split("## Dependencies").next())
            .unwrap();
        let block: Vec<&str> = section
            .lines()
            .filter_map(|l| l.strip_prefix("    "))
            .collect();
        words(&block.join("\n"))
    }

    #[test]
    fn the_about_panel_carries_search_s_mit_notice_itself() {
        let info = about_info();
        assert_eq!(info.name, "Emblem");
        assert_eq!(info.unbundled_version, env!("CARGO_PKG_VERSION"));
        let credits = words(info.credits);
        // The notice that travels with the app: the copyright line and the permission sentence,
        // and all of it, word for word as the notices file has it.
        assert!(credits.contains("Copyright (c) 2026 Office Commun"));
        assert!(credits.contains(
            "Permission is hereby granted, free of charge, to any person obtaining a copy"
        ));
        assert!(credits.contains(
            "The above copyright notice and this permission notice shall be included in all \
             copies or substantial portions of the Software."
        ));
        let notice = search_notice();
        assert!(notice.starts_with("MIT License Copyright (c) 2026 Office Commun"));
        assert!(notice.ends_with("OTHER DEALINGS IN THE SOFTWARE."));
        assert!(
            credits.contains(&notice),
            "the credits drifted from the notices file"
        );
        // It does not point at a file the bundle lacks, and it uses Search's name only as credit.
        assert!(!credits.contains("THIRD_PARTY_NOTICES"));
        assert!(credits.contains("Emblem studies"));
    }

    #[test]
    fn pin_or_unpin_flips_what_the_selected_tab_is() {
        let mut tab = Tab::new(TabId(7), Millis(0));
        tab.pinned = false;
        assert_eq!(pin_toggle_params(&tab), json!({ "id": 7, "pinned": true }));
        tab.pinned = true;
        assert_eq!(pin_toggle_params(&tab), json!({ "id": 7, "pinned": false }));
        // Both pass `tab.pin`'s own params check.
        let registry = Registry::build(cmds::all()).unwrap();
        let spec = registry.get("tab.pin").unwrap();
        assert!(spec.check_params(&pin_toggle_params(&tab)).is_ok());
        tab.pinned = false;
        assert!(spec.check_params(&pin_toggle_params(&tab)).is_ok());
    }

    /// The window's commands that no menu item runs, and where the person has them instead. A new
    /// command on the window's surface is either a menu item or one more line here.
    const NOT_IN_THE_MENUS: &[(&str, &str)] = &[
        (
            "bookmark.export",
            "the Bookmarks page (it runs the file panel)",
        ),
        (
            "bookmark.import",
            "the Bookmarks page (it runs the file panel)",
        ),
        ("bookmark.move", "dragging on the Bookmarks page"),
        ("bookmark.newFolder", "the Bookmarks page"),
        ("bookmark.remove", "the Bookmarks page"),
        ("bookmark.rename", "the Bookmarks page"),
        ("curtain.remove", "the Hidden page"),
        ("dialog.answer", "the banner a page's dialog puts up"),
        ("download.cancel", "the Downloads page"),
        ("download.clear", "the Downloads page"),
        ("download.pause", "the Downloads page"),
        ("download.remove", "the Downloads page"),
        ("download.resume", "the Downloads page"),
        ("download.reveal", "the Downloads page"),
        ("field.submit", "Enter in the address field"),
        ("field.suggest", "typing in the address field"),
        (
            "history.clear",
            "the History page's Clear\u{2026} (a menu item needs a sheet to ask first)",
        ),
        ("history.remove", "the History page"),
        ("history.search", "the History page's search field"),
        (
            "page.editing",
            "Paste and Go asks it of the page before it opens the clipboard",
        ),
        ("popup.allowSite", "the blocked-popups banner"),
        ("popup.open", "the blocked-popups banner"),
        ("settings.set", "the Settings page"),
        ("shield.pause", "nothing yet: no control runs it"),
        ("tab.move", "dragging a tab"),
        ("tab.navigate", "the address field"),
        ("tab.select", "clicking a tab"),
        (
            "update.install",
            "the Settings page, by design: never a key press mid-session",
        ),
        ("window.setSidebarWidth", "dragging the sidebar's edge"),
    ];

    #[test]
    fn every_window_command_is_in_a_menu_or_listed_with_where_it_is() {
        let registry = Registry::build(cmds::all()).unwrap();
        let on_window: Vec<&str> = registry
            .iter()
            .filter(|s| s.surfaces().contains(emblem_engine::Surface::Ui))
            .map(|s| s.id())
            .collect();
        // What the menu items run: commands, and the items that run one with the window's state
        // (Pin or Unpin runs `tab.pin`, Find runs `page.find` and `page.findEnd`).
        let mut reached: Vec<String> = Vec::new();
        for (_, _, action) in action_items() {
            if let Some(command) = action.as_any().downcast_ref::<RunCommand>() {
                reached.push(command.id.to_owned());
            }
            if action.partial_eq(&TogglePin) {
                reached.push("tab.pin".to_owned());
            }
            if action.partial_eq(&FindOpen) {
                reached.extend(["page.find".to_owned(), "page.findEnd".to_owned()]);
            }
        }
        for id in &on_window {
            let listed = NOT_IN_THE_MENUS.iter().any(|(listed, _)| listed == id);
            assert!(
                reached.iter().any(|r| r == id) != listed,
                "{id}: in a menu {}, listed {listed}",
                !listed
            );
        }
        // No stale line: each listed id is a command on the window's surface.
        for (id, _) in NOT_IN_THE_MENUS {
            assert!(on_window.contains(id), "{id} is not a window command");
        }
    }
}
