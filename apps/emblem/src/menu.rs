//! The menu bar, as a Mac app has it, and what its standard items do.
//!
//! The menus are data (`menus()`): GPUI builds the NSMenu from them (`set_menus`), and takes each
//! item's shortcut from the key binding of its action, so the shortcuts come from the one key
//! table (`emblem_blueprint::Keymap`): commands, the window's keys and the Mac's standard keys.
//! The tests read the same data: every shortcut is a menu item and every menu item that has no
//! shortcut says why, and no chord is bound twice.
//!
//! - **Emblem**: About, Welcome… (issue #4), Check for Updates…, Settings…, Passwords… ⌥⌘L (P4), Services (AppKit
//!   fills it), Hide Emblem
//!   ⌘H, Hide Others ⌥⌘H, Show All, Quit Emblem ⌘Q.
//! - **File**, **Edit**, **View**, **Tabs**, **Bookmarks**, **History**: Emblem's commands, in
//!   Search's order (P3e decision 12): Open Location… is File's, Back and Forward are Tabs', Show
//!   Downloads is History's, and Share…, Save Page As…, Export as PDF…, Print… end File. Some words
//!   and checks follow the state (`MenuModel`, decision 9): Hide Sidebar / Show Sidebar, Move Tabs
//!   to the Top / to the Sidebar, the Show Bookmarks Bar check, Add This Page / Edit Bookmark…
//!   (issue #7: renamed in place, `Change::PageWords`, so visiting pages builds no menu). Recently Visited and Recently
//!   Closed (History) and All Bookmarks (Bookmarks) are submenus built empty and filled when they
//!   open (`menu_lists`, decision 10). The Web Inspector's three items show only with `web_inspector`
//!   on, Search Tabs… only with `tab_switching` on, and the seven split-view items (#28) only with
//!   `split_view` on.
//! - **Window**: Minimize ⌘M, Zoom, Bring All to Front. GPUI names a menu called "Window" as
//!   `NSApp.windowsMenu`, so AppKit appends the list of windows.
//! - **Help**: nothing of its own. `emblem_sys_mac::set_help_menu` names it `NSApp.helpMenu`, so
//!   AppKit gives it its search field, which finds any menu item of the app.
//!
//! With the `spaces` flag on (P5) the bar also has **File > Profile**, **Tabs > Space** and
//! **Tabs > Move Tab to Space**, whose items are the person's spaces and profiles: `menus_for` builds
//! them from a `MenuModel` (the little the bar shows of the state), and `app` rebuilds the bar with
//! `set_menus` only when the model changes, never per frame. With the flag off the model is
//! `MenuModel::off()` and the bar is what it always was.
//!
//! The standard items are GPUI actions with no command behind them (the engine never sees them):
//! `About` is AppKit's about panel, `Hide`, `HideOthers` and `ShowAll` are GPUI's own calls
//! (`App::hide`, `hide_other_apps`, `unhide_other_apps`), `Minimize`, `Zoom` and `BringAllToFront`
//! act on the browser window, `CloseWindow` does what the red button does. Each handler runs under
//! `trampoline::guard` (R5).

use crate::platform::sys::{AboutInfo, trampoline};
use emblem_blueprint::{Flags, Keymap, SystemAction, TabsPosition};
use emblem_domain::BrowserState;
use emblem_domain::bookmarks::page_to_keep;
use emblem_primitives::{ProfileId, SiteUrl, SpaceId};
use gpui::{App, Menu, MenuItem, OsAction, SharedString, SystemMenuType, WindowHandle, actions};
use serde_json::{Value, json};

use crate::app::{
    Browser, CURTAIN_PICK, ClearHistory, EditCopy, EditCut, EditPaste, EditRedo, EditSelectAll,
    EditUndo, FindNext, FindOpen, FindPrev, PIP_TOGGLE, PasteAndGoMenu, Quit, READER_TOGGLE,
    RunCommand, RunCommandWith, SearchTabs, UPDATE_CHECK_NOW,
};
use crate::menu_lists::{ALL_BOOKMARKS, RECENTLY_CLOSED, RECENTLY_VISITED};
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
        TogglePin,
        RenameTab
    ]
);

/// The card a menu item asks the window to open. A menu cannot ask for a name, so the items that
/// need one (New Space…, Rename “X”…, New Profile…, Rename Profile…, Delete Profile…) open a card of
/// the sidebar foot's instead (`app::open_space_card`), the same card the foot opens
/// (`space_forms::card_for`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardKind {
    NewSpace,
    /// Renames the current space (Search's "Rename “X”…").
    RenameSpace,
    NewProfile,
    /// Renames the current profile.
    RenameProfile,
    /// Deletes the current profile (never Personal).
    DeleteProfile,
}

/// A menu item that opens a card (`app::open_space_card`). UI only: the engine never sees it; the
/// card's own button runs the command (`space.new`, `profile.rename`, ...).
#[derive(Debug, Clone, PartialEq, Eq, gpui::Action)]
#[action(namespace = emblem, no_json, no_register)]
pub struct OpenSpaceCard {
    pub kind: CardKind,
}

/// What the bar shows of the state, and nothing else: whether spaces and profiles are on, the
/// spaces (id and name) in order and which one is current, the profiles and which one is current;
/// and (P3e) whether the sidebar is folded, whether the tabs are on the left, whether the bookmarks
/// bar is on, and the two flags that show items (`web_inspector`, `tab_switching`). It is the key
/// of the dynamic menus: `app` builds the bar from it and rebuilds the bar only when a new model is
/// not equal to the one on show (`refresh`). Tabs opening and closing, pages loading and every
/// other change of the state leave it as it was; each of the P3e fields changes only by a person's
/// click or key, so the rebuilds (and the actions GPUI keeps of each) are bounded by what they do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuModel {
    on: bool,
    spaces: Vec<(SpaceId, String)>,
    space: SpaceId,
    profiles: Vec<(ProfileId, String)>,
    profile: ProfileId,
    /// The sidebar is folded away (View says Show Sidebar).
    pub sidebar_folded: bool,
    /// The tabs are in the sidebar (View says Move Tabs to the Top).
    pub tabs_left: bool,
    /// The bookmarks bar is on (Bookmarks > Show Bookmarks Bar is checked).
    pub bookmarks_bar: bool,
    /// `web_inspector` is on: View has the inspector's three items.
    pub inspector_on: bool,
    /// `tab_switching` is on: Tabs has Search Tabs….
    pub switching_on: bool,
    /// `split_view` is on (#28): Tabs has the split-view items.
    pub split_on: bool,
    /// The split pair currently on screen is stacked (`SplitAxis::Rows`): Tabs words the focus
    /// items "Focus Top Page" / "Focus Bottom Page" instead of Left / Right.
    pub split_rows: bool,
    /// `several_windows` is on, where the app can show them (#29): File has New Window and Reopen
    /// Closed Window, Tabs has Move Tab to New Window.
    pub several_on: bool,
    /// The selected tab's page is bookmarked: ⇧⌘B opens its card, and Bookmarks says Edit
    /// Bookmark… (`BrowserState::kept_page`).
    pub page_kept: bool,
}

impl MenuModel {
    /// Every flag off and a fresh window (the sidebar showing, on the left, no bookmarks bar): no
    /// space or profile item, whatever the state holds.
    pub fn off() -> MenuModel {
        MenuModel {
            on: false,
            spaces: Vec::new(),
            space: SpaceId::FIRST,
            profiles: Vec::new(),
            profile: ProfileId::personal(),
            sidebar_folded: false,
            tabs_left: true,
            bookmarks_bar: false,
            inspector_on: false,
            switching_on: false,
            split_on: false,
            split_rows: false,
            several_on: false,
            page_kept: false,
        }
    }

    /// The model of `state`. Looks the page up in the bookmarks each time: what asks on every
    /// change of the browser uses `with` and a `KeptPage`.
    pub fn of(state: &BrowserState) -> MenuModel {
        MenuModel::with(state, state.kept_page().is_some())
    }

    /// The model of `state`, whose selected page is bookmarked or not (`page_kept`). With the spaces flag off the spaces and profiles are `off()`'s, so a
    /// change of spaces or profiles that nobody sees does not rebuild the bar.
    pub fn with(state: &BrowserState, page_kept: bool) -> MenuModel {
        let flags = &state.settings.flags;
        let shown = MenuModel {
            sidebar_folded: state.sidebar_folded,
            tabs_left: state.settings.tabs_position == TabsPosition::Left,
            bookmarks_bar: flags.bookmarks_bar,
            inspector_on: flags.web_inspector,
            switching_on: flags.tab_switching,
            split_on: flags.split_view,
            split_rows: state
                .shown_pair()
                .is_some_and(|p| p.axis == emblem_domain::tabs::SplitAxis::Rows),
            several_on: flags.several_windows && state.windows.host,
            page_kept,
            ..MenuModel::off()
        };
        if !flags.spaces {
            return shown;
        }
        MenuModel {
            on: true,
            spaces: state
                .spaces
                .list()
                .iter()
                .map(|s| (s.id, s.name.clone()))
                .collect(),
            space: state.spaces.current(),
            profiles: state
                .profiles
                .list()
                .iter()
                .map(|p| (p.id.clone(), p.name.clone()))
                .collect(),
            profile: state.profiles.current().clone(),
            ..shown
        }
    }
}

impl MenuModel {
    /// The flags that gate keys (`spaces`, `web_inspector`, `tab_switching`, `split_view`,
    /// `several_windows`), as
    /// the model shows them; every other flag off. `app` binds the keys for these, and again when
    /// they change.
    pub fn key_flags(&self) -> Flags {
        Flags {
            spaces: self.on,
            web_inspector: self.inspector_on,
            tab_switching: self.switching_on,
            split_view: self.split_on,
            several_windows: self.several_on,
            ..Flags::default()
        }
    }

    /// View's fold item: what ⌘S does now. In Top mode there is no sidebar to show or hide (⌘S
    /// flips the fold the sidebar will have when the tabs go back to it), so the item keeps the
    /// neutral words.
    pub fn sidebar_words(&self) -> &'static str {
        match (self.tabs_left, self.sidebar_folded) {
            (true, false) => "Hide Sidebar",
            (true, true) => "Show Sidebar",
            (false, _) => "Show or Hide Sidebar",
        }
    }

    /// View's tabs-position item: where ⇧⌘S puts the tabs.
    pub fn tabs_position_words(&self) -> &'static str {
        if self.tabs_left {
            "Move Tabs to the Top"
        } else {
            "Move Tabs to the Sidebar"
        }
    }

    /// Bookmarks' first item: what ⇧⌘B does now.
    pub fn page_words(&self) -> &'static str {
        page_words(self.page_kept)
    }

    /// `settings.set`'s params for Show Bookmarks Bar: the opposite of what is on.
    pub fn bookmarks_bar_params(&self) -> Value {
        json!({ "key": "flags.bookmarks_bar", "value": !self.bookmarks_bar })
    }
}

impl Default for MenuModel {
    fn default() -> MenuModel {
        MenuModel::off()
    }
}

fn page_words(kept: bool) -> &'static str {
    if kept {
        "Edit Bookmark\u{2026}"
    } else {
        "Add This Page"
    }
}

/// What a new model asks of the bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    /// It shows the same.
    Nothing,
    /// Only Bookmarks' first item reads otherwise: `from` becomes `to` on the item itself. GPUI
    /// keeps the actions of every bar it was ever given, so a bar for each bookmarked page the
    /// person visits would grow for as long as the browser runs.
    PageWords {
        from: &'static str,
        to: &'static str,
    },
    /// Build it again.
    Bar,
}

/// Puts `now` on show and says what the bar needs for it.
pub fn refresh(shown: &mut MenuModel, now: MenuModel) -> Change {
    if *shown == now {
        return Change::Nothing;
    }
    let (from, to) = (shown.page_words(), now.page_words());
    shown.page_kept = now.page_kept;
    if *shown == now {
        return Change::PageWords { from, to };
    }
    *shown = now;
    Change::Bar
}

/// Whether the selected page is bookmarked, remembered: the bookmarks (up to 20,000) are searched
/// when the page or the bookmarks change, not at each of the browser's changes.
#[derive(Debug, Default)]
pub struct KeptPage {
    /// The bookmarks' revision and the page (`None`: nothing that may be kept) it was looked up for.
    at: Option<(u64, Option<SiteUrl>)>,
    kept: bool,
}

impl KeptPage {
    pub fn of(&mut self, state: &BrowserState) -> bool {
        self.look(state, |state| state.kept_page().is_some())
    }

    fn look(&mut self, state: &BrowserState, search: impl FnOnce(&BrowserState) -> bool) -> bool {
        let page = state
            .strip
            .selected_tab()
            .and_then(|tab| page_to_keep(tab).ok());
        let now = Some((state.bookmarks_rev, page));
        if self.at != now {
            self.kept = matches!(&now, Some((_, Some(_)))) && search(state);
            self.at = now;
        }
        self.kept
    }
}

/// The name of the menu with the item that `Change::PageWords` renames.
pub const BOOKMARKS_MENU: &str = "Bookmarks";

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
            crate::platform::sys::show_about(&about_info());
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
        trampoline::guard(|| bring_to_front(cx));
    });
    // The red button's path: the window goes with its tabs, and closing the last one quits
    // (`Browser::quit` writes what is pending first).
    let closer = browser.clone();
    cx.on_action(move |_: &CloseWindow, cx: &mut App| {
        trampoline::guard(|| crate::ui::windows::close_front(&closer, cx));
    });
    // The items that need a name open a card of the sidebar foot's.
    cx.on_action(|card: &OpenSpaceCard, cx: &mut App| {
        trampoline::guard(|| open_card_item(card, |kind| crate::app::open_space_card(kind, cx)));
    });
    // `TogglePin` is the window's (`WindowView::render` listens for it while a tab is selected), so
    // GPUI greys the menu item when none is.
}

/// Runs `f` on the browser's window (the suggestions and the sidebar's peek are windows too, and
/// may be the active one). An action runs while GPUI is updating the window the key or the menu
/// reached, and a window cannot be updated again inside its own update (the call would fail
/// without a word), so it is done at the end of the turn, `defer`red.
/// The app comes to the front and its main window with it (Window > Bring All to Front; a link
/// another app opened in Emblem, `links`).
pub(crate) fn bring_to_front(cx: &mut App) {
    cx.activate(true);
    on_main_window(cx, |window| window.activate_window());
}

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
    crate::ui::windows::front(cx)
}

/// The params of Emblem > Welcome… (`page.open`).
pub(crate) const WELCOME_PARAMS: &str = r#"{"page":"welcome"}"#;

fn command(name: &'static str, id: &'static str) -> MenuItem {
    MenuItem::action(name, RunCommand::new(id))
}

/// A menu item for the keymap's binding at `accelerator`, so the item runs exactly what the
/// shortcut does (and the menu shows the shortcut). An accelerator the keymap does not bind
/// gives an item that runs `id` with no params, which `every_menu_command_is_known` catches.
fn bound(name: impl Into<SharedString>, id: &'static str, accelerator: &str) -> MenuItem {
    let params = Keymap::default()
        .bindings()
        .iter()
        .find(|b| b.id == id && b.accel == accelerator)
        .and_then(|b| b.params);
    MenuItem::action(name, RunCommand { id, params })
}

/// A menu item that runs `id` with params only known now (a space's or a profile's id).
fn run_with(name: impl Into<SharedString>, id: &'static str, params: &Value) -> MenuItem {
    MenuItem::action(
        name,
        RunCommandWith {
            id,
            params: params.to_string(),
        },
    )
}

/// A menu item that opens a card.
fn card(name: impl Into<SharedString>, kind: CardKind) -> MenuItem {
    MenuItem::action(name, OpenSpaceCard { kind })
}

/// What an item that opens a card does: asks `open` for the card of the item's own kind. (The
/// handler passes `app::open_space_card`; a test passes a closure and sees which kind it got.)
pub fn open_card_item(item: &OpenSpaceCard, open: impl FnOnce(CardKind)) {
    open(item.kind);
}

/// Focus Other Page's params (`split.focus`): no key on either OS.
pub(crate) const FOCUS_OTHER_PARAMS: &str = r#"{"side":"other"}"#;

/// The labels for the two `split.focus` sides: Top/Bottom when the pair on screen is stacked
/// (`Rows`), Left/Right otherwise (`Columns` or no pair on screen). Shared by the Mac menu bar and
/// the Windows App Menu.
pub(crate) fn split_focus_labels(rows: bool) -> (&'static str, &'static str) {
    if rows {
        ("Focus Top Page", "Focus Bottom Page")
    } else {
        ("Focus Left Page", "Focus Right Page")
    }
}

/// **Tabs**' split-view items (#28), with `split_view` on: Split Current Page ⌥⌘N, Focus
/// Left/Right (or Top/Bottom for `Rows`) Page ⌃←/⌃→, Focus Other Page, Swap Pages, Rotate Split,
/// Separate Split Tabs, Close Both Pages. Always enabled: without a pair on screen they answer
/// "No split view on screen."
fn split_items(rows: bool) -> [MenuItem; 8] {
    let (first, second) = split_focus_labels(rows);
    [
        bound("Split Current Page", "split.open", "cmd-alt-n"),
        bound(first, "split.focus", "ctrl-left"),
        bound(second, "split.focus", "ctrl-right"),
        MenuItem::action(
            "Focus Other Page",
            RunCommand {
                id: "split.focus",
                params: Some(FOCUS_OTHER_PARAMS),
            },
        ),
        command("Swap Pages", "split.swap"),
        command("Rotate Split", "split.rotate"),
        command("Separate Split Tabs", "split.separate"),
        command("Close Both Pages", "split.closeBoth"),
    ]
}

fn tab_number(name: &'static str, n: u8) -> MenuItem {
    bound(name, "tab.selectIndex", &format!("cmd-{n}"))
}

/// The most spaces that have a key: ⌃1 to ⌃9.
const KEYED_SPACES: usize = 9;

/// **Tabs > Space**: New Space…, Next Space, Previous Space, then each space (a check on the
/// current one; ⌃1 to ⌃9 on the first nine, which run what the keys run), then Rename “X”… for the
/// current space (as Search's space menu has it).
fn space_submenu(model: &MenuModel) -> MenuItem {
    let several = model.spaces.len() > 1;
    let mut items = vec![
        card("New Space\u{2026}", CardKind::NewSpace),
        command("Next Space", "space.next").disabled(!several),
        command("Previous Space", "space.prev").disabled(!several),
        MenuItem::separator(),
    ];
    for (at, (id, name)) in model.spaces.iter().enumerate() {
        let item = if at < KEYED_SPACES {
            bound(
                name.clone(),
                "space.enterIndex",
                &format!("ctrl-{}", at + 1),
            )
        } else {
            run_with(name.clone(), "space.enter", &json!({ "space": id.get() }))
        };
        items.push(item.checked(*id == model.space));
    }
    if let Some((_, name)) = model.spaces.iter().find(|(id, _)| *id == model.space) {
        items.push(MenuItem::separator());
        items.push(card(
            format!("Rename \u{201c}{name}\u{201d}\u{2026}"),
            CardKind::RenameSpace,
        ));
    }
    MenuItem::submenu(Menu::new("Space").items(items))
}

/// **Tabs > Move Tab to Space**: every space but the current one; greyed with only one space.
fn move_submenu(model: &MenuModel) -> MenuItem {
    let items: Vec<MenuItem> = model
        .spaces
        .iter()
        .filter(|(id, _)| *id != model.space)
        .map(|(id, name)| {
            run_with(
                name.clone(),
                "tab.moveToSpace",
                &json!({ "space": id.get() }),
            )
        })
        .collect();
    let none = items.is_empty();
    MenuItem::submenu(Menu::new("Move Tab to Space").items(items).disabled(none))
}

/// **File > Profile**: the profiles with a check on the current one (from two on), then New
/// Profile…, Rename Profile… and, but never for Personal, Delete Profile… (the last two act on the
/// current profile).
fn profile_submenu(model: &MenuModel) -> MenuItem {
    let mut items = Vec::new();
    if model.profiles.len() > 1 {
        for (id, name) in &model.profiles {
            items.push(
                run_with(
                    name.clone(),
                    "profile.switch",
                    &json!({ "profile": id.as_str() }),
                )
                .checked(*id == model.profile),
            );
        }
        items.push(MenuItem::separator());
    }
    items.push(card("New Profile\u{2026}", CardKind::NewProfile));
    items.push(card("Rename Profile\u{2026}", CardKind::RenameProfile));
    if !model.profile.is_personal() {
        items.push(card("Delete Profile\u{2026}", CardKind::DeleteProfile));
    }
    MenuItem::submenu(Menu::new("Profile").items(items))
}

/// The menu bar with every flag off and a fresh window (`menus_for(&MenuModel::off())`): what the
/// tests of today's menus read.
#[cfg(test)]
pub fn menus() -> Vec<Menu> {
    menus_for(&MenuModel::off())
}

/// A submenu built empty, filled when it opens (`menu_lists::attach_all`).
fn lazy(name: &'static str) -> MenuItem {
    MenuItem::submenu(Menu::new(name))
}

/// The menu bar. Every keymap shortcut is also a menu item (ADR-001), and the edit items are
/// `OsAction`s so a focused page gets them. With spaces on (`model`) File gains its Profile
/// submenu and Tabs its Space and Move Tab to Space submenus; with `web_inspector` on View gains
/// the inspector's items, with `tab_switching` on Tabs gains Search Tabs….
pub fn menus_for(model: &MenuModel) -> Vec<Menu> {
    let mut file = Vec::new();
    if model.on {
        file.push(profile_submenu(model));
        file.push(MenuItem::separator());
    }
    if model.several_on {
        file.push(command("New Window", "window.new"));
    }
    file.extend([
        command("New Tab", "tab.new"),
        command("New Private Tab", "tab.newPrivate"),
        command("Reopen Closed Tab", "tab.reopen"),
    ]);
    if model.several_on {
        file.push(command("Reopen Closed Window", "window.reopen"));
    }
    file.extend([
        MenuItem::separator(),
        command("Open Location\u{2026}", "field.focus"),
        MenuItem::separator(),
        command("Close Tab", "tab.close"),
        MenuItem::action("Close Window", CloseWindow),
        MenuItem::separator(),
        command("Share\u{2026}", "page.share"),
        command("Save Page As\u{2026}", "page.savePage"),
        command("Export as PDF\u{2026}", "page.exportPdf"),
        bound("Print\u{2026}", "page.print", "cmd-p"),
    ]);
    let mut view = vec![
        bound(model.sidebar_words(), "window.toggleSidebar", "cmd-s"),
        command(model.tabs_position_words(), "window.toggleTabsPosition"),
        MenuItem::separator(),
        command("Reload Page", "tab.reload"),
        bound("Reload Page From Origin", "tab.reload", "cmd-alt-r"),
        command("Stop Loading", "tab.stop"),
        MenuItem::separator(),
        bound("Show Reader", READER_TOGGLE, "cmd-shift-r"),
        bound("Picture in Picture", PIP_TOGGLE, "cmd-shift-p"),
        MenuItem::separator(),
        bound("Hide Part of the Page\u{2026}", CURTAIN_PICK, "cmd-shift-h"),
        bound("Show What I Hid", "curtain.list", "cmd-shift-u"),
        MenuItem::separator(),
        bound("Zoom In", "page.zoom", "cmd-+"),
        bound("Zoom Out", "page.zoom", "cmd--"),
        bound("Actual Size", "page.zoom", "cmd-0"),
    ];
    if model.inspector_on {
        view.extend([
            MenuItem::separator(),
            bound("Web Inspector", "page.inspect", "cmd-alt-i"),
            bound("JavaScript Console", "page.inspect", "cmd-alt-j"),
            bound("Inspect Element", "page.inspect", "cmd-alt-c"),
        ]);
    }
    let mut tabs = vec![
        command("Back", "tab.back"),
        command("Forward", "tab.forward"),
        MenuItem::separator(),
        command("Next Tab", "tab.selectNext"),
        command("Previous Tab", "tab.selectPrev"),
    ];
    if model.switching_on {
        tabs.push(MenuItem::action("Search Tabs\u{2026}", SearchTabs));
    }
    if model.split_on {
        tabs.push(MenuItem::separator());
        tabs.extend(split_items(model.split_rows));
    }
    tabs.extend([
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
    ]);
    if model.on {
        tabs.push(space_submenu(model));
        tabs.push(move_submenu(model));
        tabs.push(MenuItem::separator());
    }
    if model.several_on {
        tabs.push(command("Move Tab to New Window", "tab.moveToWindow"));
        tabs.push(MenuItem::separator());
    }
    tabs.extend([
        MenuItem::action("Pin or Unpin Tab", TogglePin),
        MenuItem::action("Rename Tab\u{2026}", RenameTab),
        command("Duplicate Tab", "tab.duplicate"),
        command("Copy Address", "tab.copyAddress"),
        command("Copy as Markdown Link", "tab.copyMarkdownLink"),
        MenuItem::action("Paste and Go", PasteAndGoMenu),
        MenuItem::separator(),
        command("Close Other Tabs", "tab.closeOthers"),
        command("Mute or Unmute Tab", "tab.mute"),
        command("Stop Sound in Tab", "tab.stopSound"),
    ]);
    vec![
        Menu::new("Emblem").items([
            MenuItem::action("About Emblem", About),
            // Issue #4: the first-run page, again. No key (Search has none either).
            MenuItem::action(
                "Welcome\u{2026}",
                RunCommand {
                    id: "page.open",
                    params: Some(WELCOME_PARAMS),
                },
            ),
            command("Check for Updates\u{2026}", UPDATE_CHECK_NOW),
            MenuItem::separator(),
            bound("Settings\u{2026}", "page.open", "cmd-,"),
            // P4: Search's place and key (⌥⌘L). With the `passwords` flag off the page shows only
            // its switch and one line.
            bound("Passwords\u{2026}", "page.open", "cmd-alt-l"),
            MenuItem::separator(),
            MenuItem::os_submenu("Services", SystemMenuType::Services),
            MenuItem::separator(),
            MenuItem::action("Hide Emblem", Hide),
            MenuItem::action("Hide Others", HideOthers),
            MenuItem::action("Show All", ShowAll),
            MenuItem::separator(),
            MenuItem::action("Quit Emblem", Quit),
        ]),
        Menu::new("File").items(file),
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
        Menu::new("View").items(view),
        Menu::new("Tabs").items(tabs),
        Menu::new(BOOKMARKS_MENU).items([
            bound(model.page_words(), "bookmark.add", "cmd-shift-b"),
            bound("Show Bookmarks", "page.open", "cmd-alt-b"),
            run_with(
                "Show Bookmarks Bar",
                "settings.set",
                &model.bookmarks_bar_params(),
            )
            .checked(model.bookmarks_bar),
            MenuItem::separator(),
            lazy(ALL_BOOKMARKS),
        ]),
        Menu::new("History").items([
            lazy(RECENTLY_VISITED),
            lazy(RECENTLY_CLOSED),
            MenuItem::separator(),
            bound("Show All History", "page.open", "cmd-y"),
            bound("Show Downloads", "page.open", "cmd-shift-j"),
            MenuItem::separator(),
            MenuItem::action("Clear Browsing Data\u{2026}", ClearHistory),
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

/// The Dock icon's own items, above the system's: New Window, with several windows on.
pub fn dock_menu_for(model: &MenuModel) -> Vec<MenuItem> {
    if model.several_on {
        vec![command("New Window", "window.new")]
    } else {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{PasteAndGo, global_bindings, pin_toggle_params};
    use emblem_domain::{Profile, Profiles, Space, Spaces, Tab};
    use emblem_engine::{Registry, cmds};
    use emblem_primitives::{Millis, ProfileId, SpaceId, TabId};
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

    /// The items that run an action, as (menu, name, action), submenus' items too.
    fn action_items_of(menus: &[Menu]) -> Vec<(String, String, Box<dyn gpui::Action>)> {
        fn walk(
            menu: &str,
            items: &[MenuItem],
            found: &mut Vec<(String, String, Box<dyn gpui::Action>)>,
        ) {
            for item in items {
                match item {
                    MenuItem::Action { name, action, .. } => {
                        found.push((menu.to_owned(), name.to_string(), action.boxed_clone()));
                    }
                    MenuItem::Submenu(sub) => walk(menu, &sub.items, found),
                    MenuItem::Separator | MenuItem::SystemMenu(_) => {}
                }
            }
        }
        let mut found = Vec::new();
        for menu in menus {
            walk(&menu.name, &menu.items, &mut found);
        }
        found
    }

    /// The items of the bar as it is today (the flag off).
    fn action_items() -> Vec<(String, String, Box<dyn gpui::Action>)> {
        action_items_of(&menus())
    }

    /// The bar with every flag on and every dynamic item there is: ten spaces (the tenth has no
    /// key) and three profiles with the second current (so Delete Profile… shows), the inspector's
    /// items and Search Tabs….
    fn full_bar() -> Vec<Menu> {
        let names: Vec<String> = (1..=10).map(|n| format!("Space {n}")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let mut full = state(true, &names, 0, &["Personal", "Work", "Play"], 1);
        full.settings.flags.web_inspector = true;
        full.settings.flags.tab_switching = true;
        full.settings.flags.split_view = true;
        full.settings.flags.several_windows = true;
        full.windows.host = true;
        bar(&full)
    }

    /// The items of today's bar and of `full_bar`: everything a person can click.
    fn all_action_items() -> Vec<(String, String, Box<dyn gpui::Action>)> {
        let mut found = action_items();
        found.extend(action_items_of(&full_bar()));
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
            // Mute Tab (#6): Search's has no key either.
            Box::new(RunCommand::new("tab.mute")),
            // Welcome… (issue #4): Search's has no key either.
            Box::new(RunCommand {
                id: "page.open",
                params: Some(WELCOME_PARAMS),
            }),
            // The standard app and window items macOS leaves unbound.
            Box::new(About),
            Box::new(ShowAll),
            Box::new(Zoom),
            Box::new(BringAllToFront),
            // Search has no key for pinning, or for Close Other Tabs, either.
            Box::new(TogglePin),
            Box::new(RunCommand::new("tab.closeOthers")),
            // P3e: Search has no key for Share…, Save Page As…, Export as PDF…, Copy as Markdown
            // Link or Rename Tab either. (The lazy submenus' rows are not GPUI items.)
            Box::new(RunCommand::new("page.share")),
            Box::new(RunCommand::new("page.savePage")),
            Box::new(RunCommand::new("page.exportPdf")),
            Box::new(RunCommand::new("tab.copyMarkdownLink")),
            Box::new(RenameTab),
            // Spaces and profiles (P5): the keys are ctrl-1 to ctrl-9 (Search's) and nothing else.
            // Next and Previous Space have none (ctrl-Tab is the tabs'), and the five items that
            // open a card (a name is typed there) have none in Search either.
            Box::new(RunCommand::new("space.next")),
            Box::new(RunCommand::new("space.prev")),
            Box::new(OpenSpaceCard {
                kind: CardKind::NewSpace,
            }),
            Box::new(OpenSpaceCard {
                kind: CardKind::RenameSpace,
            }),
            Box::new(OpenSpaceCard {
                kind: CardKind::NewProfile,
            }),
            Box::new(OpenSpaceCard {
                kind: CardKind::RenameProfile,
            }),
            Box::new(OpenSpaceCard {
                kind: CardKind::DeleteProfile,
            }),
            // Several windows (#29): New Window alone has a key.
            Box::new(RunCommand::new("window.reopen")),
            Box::new(RunCommand::new("tab.moveToWindow")),
            // Split view (#28): Search has keys for Split Current Page and Focus Left/Right Page
            // only.
            Box::new(RunCommand {
                id: "split.focus",
                params: Some(FOCUS_OTHER_PARAMS),
            }),
            Box::new(RunCommand::new("split.swap")),
            Box::new(RunCommand::new("split.rotate")),
            Box::new(RunCommand::new("split.separate")),
            Box::new(RunCommand::new("split.closeBoth")),
        ]
    }

    /// The menu bar with every flag off and a fresh window (P3e: Search's order, the words that
    /// follow the state, the new items), in `tree` form. With the flags off nothing of the flagged
    /// items may show.
    const TODAYS_MENUS: &[&str] = &[
        "# Emblem",
        "About Emblem = emblem::About",
        "Welcome… = page.open {\"page\":\"welcome\"}",
        "Check for Updates… = update.checkNow",
        "-",
        "Settings… = page.open {\"page\":\"settings\"}",
        "Passwords… = page.open {\"page\":\"passwords\"}",
        "-",
        ">>Services",
        "-",
        "Hide Emblem = emblem::Hide",
        "Hide Others = emblem::HideOthers",
        "Show All = emblem::ShowAll",
        "-",
        "Quit Emblem = emblem::Quit",
        "# File",
        "New Tab = tab.new",
        "New Private Tab = tab.newPrivate",
        "Reopen Closed Tab = tab.reopen",
        "-",
        "Open Location… = field.focus",
        "-",
        "Close Tab = tab.close",
        "Close Window = emblem::CloseWindow",
        "-",
        "Share… = page.share",
        "Save Page As… = page.savePage",
        "Export as PDF… = page.exportPdf",
        "Print… = page.print",
        "# Edit",
        "Undo = emblem::EditUndo",
        "Redo = emblem::EditRedo",
        "-",
        "Cut = emblem::EditCut",
        "Copy = emblem::EditCopy",
        "Paste = emblem::EditPaste",
        "Select All = emblem::EditSelectAll",
        "-",
        "Copy Clean Link = tab.copyCleanLink",
        "-",
        "Find… = emblem::FindOpen",
        "Find Next = emblem::FindNext",
        "Find Previous = emblem::FindPrev",
        "# View",
        "Hide Sidebar = window.toggleSidebar",
        "Move Tabs to the Top = window.toggleTabsPosition",
        "-",
        "Reload Page = tab.reload",
        "Reload Page From Origin = tab.reload {\"fromOrigin\":true}",
        "Stop Loading = tab.stop",
        "-",
        "Show Reader = reader.toggle",
        "Picture in Picture = pip.toggle",
        "-",
        "Hide Part of the Page… = curtain.pick",
        "Show What I Hid = curtain.list",
        "-",
        "Zoom In = page.zoom {\"step\":\"in\"}",
        "Zoom Out = page.zoom {\"step\":\"out\"}",
        "Actual Size = page.zoom {\"step\":\"reset\"}",
        "# Tabs",
        "Back = tab.back",
        "Forward = tab.forward",
        "-",
        "Next Tab = tab.selectNext",
        "Previous Tab = tab.selectPrev",
        "-",
        "Tab 1 = tab.selectIndex {\"index\":1}",
        "Tab 2 = tab.selectIndex {\"index\":2}",
        "Tab 3 = tab.selectIndex {\"index\":3}",
        "Tab 4 = tab.selectIndex {\"index\":4}",
        "Tab 5 = tab.selectIndex {\"index\":5}",
        "Tab 6 = tab.selectIndex {\"index\":6}",
        "Tab 7 = tab.selectIndex {\"index\":7}",
        "Tab 8 = tab.selectIndex {\"index\":8}",
        "Last Tab = tab.selectIndex {\"index\":9}",
        "-",
        "Pin or Unpin Tab = emblem::TogglePin",
        "Rename Tab… = emblem::RenameTab",
        "Duplicate Tab = tab.duplicate",
        "Copy Address = tab.copyAddress",
        "Copy as Markdown Link = tab.copyMarkdownLink",
        "Paste and Go = emblem::PasteAndGoMenu",
        "-",
        "Close Other Tabs = tab.closeOthers",
        "Mute or Unmute Tab = tab.mute",
        "Stop Sound in Tab = tab.stopSound",
        "# Bookmarks",
        "Add This Page = bookmark.add",
        "Show Bookmarks = page.open {\"page\":\"bookmarks\"}",
        "Show Bookmarks Bar = settings.set {\"key\":\"flags.bookmarks_bar\",\"value\":true}",
        "-",
        ">All Bookmarks",
        "# History",
        ">Recently Visited",
        ">Recently Closed",
        "-",
        "Show All History = page.open {\"page\":\"history\"}",
        "Show Downloads = page.open {\"page\":\"downloads\"}",
        "-",
        "Clear Browsing Data… = emblem::ClearHistory",
        "# Window",
        "Minimize = emblem::Minimize",
        "Zoom = emblem::Zoom",
        "-",
        "Bring All to Front = emblem::BringAllToFront",
        "# Help",
    ];

    /// A menu tree as text, one line per item, submenus indented: what the bar shows, with each
    /// item's action, check and greying.
    fn tree(menus: &[Menu]) -> Vec<String> {
        fn items(into: &mut Vec<String>, list: &[MenuItem], depth: usize) {
            let pad = "  ".repeat(depth);
            for item in list {
                match item {
                    MenuItem::Separator => into.push(format!("{pad}-")),
                    MenuItem::SystemMenu(os) => into.push(format!("{pad}>>{}", os.name)),
                    MenuItem::Submenu(sub) => {
                        let grey = if sub.disabled { " (off)" } else { "" };
                        into.push(format!("{pad}>{}{grey}", sub.name));
                        items(into, &sub.items, depth + 1);
                    }
                    MenuItem::Action {
                        name,
                        action,
                        checked,
                        disabled,
                        ..
                    } => {
                        let any = action.as_any();
                        let what = if let Some(c) = any.downcast_ref::<RunCommand>() {
                            format!("{} {}", c.id, c.params.unwrap_or(""))
                        } else if let Some(c) = any.downcast_ref::<RunCommandWith>() {
                            format!("{} {}", c.id, c.params)
                        } else if let Some(c) = any.downcast_ref::<OpenSpaceCard>() {
                            format!("card {:?}", c.kind)
                        } else {
                            action.name().to_owned()
                        };
                        let check = if *checked { " [x]" } else { "" };
                        let grey = if *disabled { " (off)" } else { "" };
                        into.push(format!("{pad}{name} = {}{check}{grey}", what.trim_end()));
                    }
                }
            }
        }
        let mut out = Vec::new();
        for menu in menus {
            out.push(format!("# {}", menu.name));
            items(&mut out, &menu.items, 0);
        }
        out
    }

    /// The submenu `sub` of menu `menu` as `tree` lines, headed by a line when it is greyed.
    fn submenu(menus: &[Menu], menu: &str, sub: &str) -> Vec<String> {
        let lines = tree(menus);
        let head = lines
            .iter()
            .position(|l| l == &format!("# {menu}"))
            .unwrap_or_else(|| panic!("no {menu} menu"));
        let at = lines[head..]
            .iter()
            .position(|l| l == &format!(">{sub}") || l == &format!(">{sub} (off)"))
            .map(|n| head + n)
            .unwrap_or_else(|| panic!("no {menu} > {sub}"));
        let mut out = Vec::new();
        if lines[at].ends_with("(off)") {
            out.push("(the submenu is greyed)".to_owned());
        }
        out.extend(
            lines[at + 1..]
                .iter()
                .take_while(|l| l.starts_with("  "))
                .map(|l| l[2..].to_owned()),
        );
        out
    }

    /// A state with these spaces (ids 1, 2, ...; `current` is an index) and profiles (`personal`,
    /// `p2`, ...; `at` is the current one) and the spaces flag `on`.
    /// A new state with split view off, which it is not by default (ADR-016): the bar without its items.
    fn plain() -> BrowserState {
        let mut state = BrowserState::default();
        state.settings.flags.split_view = false;
        state
    }

    fn state(
        on: bool,
        spaces: &[&str],
        current: usize,
        profiles: &[&str],
        at: usize,
    ) -> BrowserState {
        let mut state = plain();
        state.settings.flags.spaces = on;
        let list: Vec<Space> = (1u64..)
            .zip(spaces)
            .map(|(id, name)| Space {
                id: SpaceId::from_raw(id),
                name: (*name).to_owned(),
                icon: "\u{1f3e0}".to_owned(),
                shares_sign_ins: true,
                agent: false,
                accent: 0,
                new_tab: None,
            })
            .collect();
        let current = list[current].id;
        state.spaces = Spaces::from_parts(list, current);
        let list: Vec<Profile> = profiles
            .iter()
            .enumerate()
            .map(|(i, name)| Profile {
                id: if i == 0 {
                    ProfileId::personal()
                } else {
                    ProfileId::parse(&format!("p{}", i + 1)).unwrap()
                },
                name: (*name).to_owned(),
            })
            .collect();
        let current = list[at].id.clone();
        state.profiles = Profiles::from_parts(list, current);
        state
    }

    fn bar(state: &BrowserState) -> Vec<Menu> {
        menus_for(&MenuModel::of(state))
    }

    #[test]
    fn with_the_flag_off_the_menus_are_exactly_what_they_were() {
        // Many spaces and profiles in the state change nothing while the flag is off (R6).
        let many = state(false, &["A", "B", "C"], 1, &["Personal", "Work"], 1);
        let was: Vec<String> = TODAYS_MENUS.iter().map(|l| (*l).to_owned()).collect();
        for (what, menus) in [
            ("menus()", menus()),
            ("the off model", menus_for(&MenuModel::off())),
            ("a state with the flag off", bar(&many)),
        ] {
            assert_eq!(tree(&menus), was, "{what}");
        }
    }

    #[test]
    fn the_space_submenus_with_one_space() {
        let one = bar(&state(true, &["Personal"], 0, &["Personal"], 0));
        assert_eq!(
            submenu(&one, "Tabs", "Space"),
            [
                "New Space\u{2026} = card NewSpace",
                "Next Space = space.next (off)",
                "Previous Space = space.prev (off)",
                "-",
                r#"Personal = space.enterIndex {"index":1} [x]"#,
                "-",
                "Rename \u{201c}Personal\u{201d}\u{2026} = card RenameSpace",
            ]
        );
        // Nothing to move a tab to.
        assert_eq!(
            submenu(&one, "Tabs", "Move Tab to Space"),
            ["(the submenu is greyed)"]
        );
    }

    #[test]
    fn the_space_submenus_with_three_spaces() {
        let three = bar(&state(
            true,
            &["Personal", "Work", "Play"],
            1,
            &["Personal"],
            0,
        ));
        assert_eq!(
            submenu(&three, "Tabs", "Space"),
            [
                "New Space\u{2026} = card NewSpace",
                "Next Space = space.next",
                "Previous Space = space.prev",
                "-",
                r#"Personal = space.enterIndex {"index":1}"#,
                r#"Work = space.enterIndex {"index":2} [x]"#,
                r#"Play = space.enterIndex {"index":3}"#,
                "-",
                // The current space's own name.
                "Rename \u{201c}Work\u{201d}\u{2026} = card RenameSpace",
            ]
        );
        // Every space but the current one.
        assert_eq!(
            submenu(&three, "Tabs", "Move Tab to Space"),
            [
                r#"Personal = tab.moveToSpace {"space":1}"#,
                r#"Play = tab.moveToSpace {"space":3}"#,
            ]
        );
        // The two submenus sit between the tab numbers and Pin or Unpin; the rest of Tabs is as it
        // was.
        let lines = tree(&three);
        let last = lines
            .iter()
            .position(|l| l.starts_with("Last Tab"))
            .unwrap();
        assert_eq!(lines[last + 1], "-");
        assert_eq!(lines[last + 2], ">Space");
        let moves = lines
            .iter()
            .position(|l| l == ">Move Tab to Space")
            .unwrap();
        assert_eq!(moves, last + 2 + 10, "Space has 9 items after its own line");
        assert_eq!(lines[moves + 3], "-");
        assert!(lines[moves + 4].starts_with("Pin or Unpin Tab"));
    }

    #[test]
    fn only_the_first_nine_spaces_have_control_n() {
        let names: Vec<String> = (1..=10).map(|n| format!("Space {n}")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let ten = bar(&state(true, &names, 9, &["Personal"], 0));
        let lines = submenu(&ten, "Tabs", "Space");
        // After New Space..., Next, Previous and the separator: ten spaces, then a separator and
        // Rename “Space 10”….
        let spaces = &lines[4..];
        assert_eq!(spaces.len(), 12);
        assert_eq!(spaces[10], "-");
        assert_eq!(
            spaces[11],
            "Rename \u{201c}Space 10\u{201d}\u{2026} = card RenameSpace"
        );
        for (n, line) in spaces.iter().take(9).enumerate() {
            let want = format!("Space {} = space.enterIndex {{\"index\":{}}}", n + 1, n + 1);
            assert_eq!(*line, want);
        }
        // The tenth has no key: it names its space, and it is the current one.
        assert_eq!(spaces[9], r#"Space 10 = space.enter {"space":10} [x]"#);
        // The ninth's chord is the keymap's ctrl-9: the item runs what the key runs.
        let nine = global_bindings(&Keymap::default())
            .into_iter()
            .find(|(accelerator, _)| *accelerator == "ctrl-9")
            .unwrap();
        assert!(
            action_items_of(&ten)
                .iter()
                .any(|(_, name, a)| name == "Space 9" && a.partial_eq(nine.1.as_ref()))
        );
        // Move Tab to Space lists the nine others, the tenth being current.
        assert_eq!(submenu(&ten, "Tabs", "Move Tab to Space").len(), 9);
    }

    #[test]
    fn the_profile_submenu_with_one_profile_offers_new_and_rename_only() {
        let one = bar(&state(true, &["Personal"], 0, &["Personal"], 0));
        assert_eq!(
            submenu(&one, "File", "Profile"),
            [
                "New Profile\u{2026} = card NewProfile",
                "Rename Profile\u{2026} = card RenameProfile",
            ]
        );
    }

    #[test]
    fn the_profile_submenu_lists_profiles_from_two_and_hides_delete_for_personal() {
        let two = bar(&state(true, &["Personal"], 0, &["Personal", "Work"], 0));
        assert_eq!(
            submenu(&two, "File", "Profile"),
            [
                r#"Personal = profile.switch {"profile":"personal"} [x]"#,
                r#"Work = profile.switch {"profile":"p2"}"#,
                "-",
                "New Profile\u{2026} = card NewProfile",
                "Rename Profile\u{2026} = card RenameProfile",
            ]
        );
        // On the other profile: it is the checked one, and it can be deleted.
        let work = bar(&state(true, &["Personal"], 0, &["Personal", "Work"], 1));
        assert_eq!(
            submenu(&work, "File", "Profile"),
            [
                r#"Personal = profile.switch {"profile":"personal"}"#,
                r#"Work = profile.switch {"profile":"p2"} [x]"#,
                "-",
                "New Profile\u{2026} = card NewProfile",
                "Rename Profile\u{2026} = card RenameProfile",
                "Delete Profile\u{2026} = card DeleteProfile",
            ]
        );
        // The Profile submenu leads File, then a separator, then File as it was.
        let file = tree(&two);
        let at = file.iter().position(|l| l == "# File").unwrap();
        assert_eq!(file[at + 1], ">Profile");
        let after = file.iter().position(|l| l.starts_with("New Tab")).unwrap();
        assert_eq!(file[after - 1], "-");
    }

    #[test]
    fn the_prompt_items_open_the_card_of_their_kind() {
        let two = bar(&state(
            true,
            &["Personal", "Work"],
            0,
            &["Personal", "Work"],
            1,
        ));
        let mut found: Vec<(String, CardKind)> = Vec::new();
        for (_, name, action) in action_items_of(&two) {
            if let Some(card) = action.as_any().downcast_ref::<OpenSpaceCard>() {
                assert!(
                    name.ends_with('\u{2026}'),
                    "{name} opens a card: it ends in an ellipsis"
                );
                found.push((name, card.kind));
            }
        }
        // File's come first (the bar's order), then Tabs'.
        assert_eq!(
            found,
            [
                ("New Profile\u{2026}".to_owned(), CardKind::NewProfile),
                ("Rename Profile\u{2026}".to_owned(), CardKind::RenameProfile),
                ("Delete Profile\u{2026}".to_owned(), CardKind::DeleteProfile),
                ("New Space\u{2026}".to_owned(), CardKind::NewSpace),
                (
                    "Rename \u{201c}Personal\u{201d}\u{2026}".to_owned(),
                    CardKind::RenameSpace
                ),
            ]
        );
    }

    /// The path from a menu item to the card: the item's own kind reaches `open_space_card`
    /// (S5 review L1: a handler that passed a constant kind passed every test).
    #[test]
    fn the_handler_passes_the_items_own_kind_to_the_seam() {
        for kind in [
            CardKind::NewSpace,
            CardKind::RenameSpace,
            CardKind::NewProfile,
            CardKind::RenameProfile,
            CardKind::DeleteProfile,
        ] {
            let mut got = None;
            open_card_item(&OpenSpaceCard { kind }, |k| got = Some(k));
            assert_eq!(got, Some(kind));
        }
        // And the handler is that function, with the real seam: source-level.
        let source = include_str!("menu.rs");
        let handler = &source[source.find("cx.on_action(|card: &OpenSpaceCard").unwrap()..];
        let handler = &handler[..handler.find("// `TogglePin`").unwrap()];
        assert!(
            handler.contains("open_card_item(card, |kind| crate::app::open_space_card(kind, cx))"),
            "{handler}"
        );
    }

    /// The seam reaches the window (it is not a stub that records a request for nobody): the
    /// foot's card is opened by `WindowView::open_space_card`, deferred to the end of the turn.
    #[test]
    fn the_seam_opens_the_card_in_the_main_window() {
        let app = include_str!("app.rs");
        let seam = &app[app.find("pub fn open_space_card(").unwrap()..];
        let seam = &seam[..seam.find("// The edit commands.").unwrap()];
        assert!(seam.contains("ui::windows::front(cx)"), "{seam}");
        assert!(seam.contains("cx.defer("), "{seam}");
        assert!(
            seam.contains("root.open_space_card(kind, window, cx)"),
            "{seam}"
        );
        // No cell, no thread-local, no `allow`: nothing is recorded for a reader that is not there.
        assert!(!app.contains("CARD_REQUEST"));
        assert!(!app.contains("take_card_request"));
        assert!(!app.contains("request_card"));
    }

    #[test]
    fn the_menus_are_rebuilt_only_when_what_they_show_changes() {
        let base = state(true, &["Personal", "Work"], 0, &["Personal"], 0);
        let shown = MenuModel::of(&base);
        // A busy browser: pages load, tabs come and go, the history grows. None of it is the
        // menus'.
        let mut busy = base.clone();
        busy.strip.tabs.push(Tab::new(TabId(7), Millis(0)));
        busy.history_rev += 5;
        busy.pressure = emblem_domain::Pressure::Warning;
        assert_eq!(MenuModel::of(&busy), shown);
        // What the bar shows: the spaces (their number and names), the current space, the
        // profiles and the current one, and the flag.
        let changed = [
            state(true, &["Personal", "Work", "Play"], 0, &["Personal"], 0),
            state(true, &["Personal"], 0, &["Personal"], 0),
            state(true, &["Personal", "Work"], 1, &["Personal"], 0),
            state(true, &["Personal", "W\u{f6}rk"], 0, &["Personal"], 0),
            state(true, &["Personal", "Work"], 0, &["Personal", "Other"], 0),
            state(true, &["Personal", "Work"], 0, &["Personal", "Other"], 1),
            state(true, &["Personal", "Work"], 0, &["Home"], 0),
            state(false, &["Personal", "Work"], 0, &["Personal"], 0),
        ];
        for (n, now) in changed.iter().enumerate() {
            assert_ne!(MenuModel::of(now), shown, "change {n}");
        }
        // Reordered: the same ids and names in another order are another bar.
        let mut swapped = base.clone();
        let mut list = swapped.spaces.list().to_vec();
        list.reverse();
        swapped.spaces = Spaces::from_parts(list, swapped.spaces.current());
        assert_ne!(MenuModel::of(&swapped), shown);
    }

    #[test]
    fn the_flag_off_model_ignores_the_spaces_and_profiles_in_the_state() {
        let off = MenuModel::off();
        assert_eq!(
            MenuModel::of(&state(false, &["A", "B"], 1, &["Personal", "Work"], 1)),
            off
        );
        assert_eq!(MenuModel::of(&plain()), off);
        // A new profile has split view (ADR-016), and nothing else that `off` has not.
        let new = MenuModel::of(&BrowserState::default());
        assert_eq!(
            new,
            MenuModel {
                split_on: true,
                ..off.clone()
            }
        );
        assert_eq!(MenuModel::default(), off);
    }

    #[test]
    fn a_refresh_says_to_rebuild_once_per_change() {
        let mut shown = MenuModel::of(&state(true, &["Personal"], 0, &["Personal"], 0));
        let same = MenuModel::of(&state(true, &["Personal"], 0, &["Personal"], 0));
        assert_eq!(refresh(&mut shown, same), Change::Nothing);
        let two = MenuModel::of(&state(true, &["Personal", "Work"], 0, &["Personal"], 0));
        assert_eq!(refresh(&mut shown, two.clone()), Change::Bar);
        assert_eq!(shown, two);
        // The same again: no second rebuild.
        assert_eq!(refresh(&mut shown, two), Change::Nothing);
    }

    /// A state whose selected tab is on `page`, with `kept` bookmarked.
    fn on_page(page: &str, kept: &str) -> BrowserState {
        let mut st = plain();
        let mut tab = Tab::new(TabId(1), Millis(0));
        tab.url = Some(SiteUrl::parse(page).unwrap());
        st.strip.tabs.push(tab);
        st.strip.selected = Some(TabId(1));
        st.bookmarks
            .add(
                emblem_domain::BookmarkTree::ROOT,
                "Kept",
                &SiteUrl::parse(kept).unwrap(),
            )
            .unwrap();
        st
    }

    /// Issue #7: the same item, key and command; the words say what it does on this page.
    #[test]
    fn the_bookmarks_menu_says_what_its_key_does_on_this_page() {
        let first = |st: &BrowserState| menu_tree(st, BOOKMARKS_MENU)[0].clone();
        let kept = on_page("https://a.example/", "https://a.example/");
        assert_eq!(first(&kept), "Edit Bookmark\u{2026} = bookmark.add");
        let other = on_page("https://a.example/x", "https://a.example/");
        assert_eq!(first(&other), "Add This Page = bookmark.add");
        // R4: a private tab on a bookmarked page does not say so.
        let mut private = kept.clone();
        private.strip.tabs[0].private = true;
        assert_eq!(first(&private), "Add This Page = bookmark.add");
    }

    /// Issue #7: a person who goes to a bookmarked page and away from it gets one item renamed each
    /// time, never a new bar, and pages that are alike in this change nothing at all.
    #[test]
    fn visiting_pages_renames_one_item_and_builds_no_bar() {
        let model = |page: &str| MenuModel::of(&on_page(page, "https://a.example/"));
        let mut shown = model("https://b.example/");
        for n in 0..50 {
            let now = model(&format!("https://b.example/{n}"));
            assert_eq!(refresh(&mut shown, now), Change::Nothing);
        }
        let (add, edit) = ("Add This Page", "Edit Bookmark\u{2026}");
        let kept = model("https://a.example/");
        assert_eq!(
            refresh(&mut shown, kept.clone()),
            Change::PageWords {
                from: add,
                to: edit
            }
        );
        assert_eq!(shown, kept);
        assert_eq!(refresh(&mut shown, kept.clone()), Change::Nothing);
        assert_eq!(
            refresh(&mut shown, model("https://b.example/")),
            Change::PageWords {
                from: edit,
                to: add
            }
        );
        // With anything else that shows, it is a new bar (which has the new words).
        let mut both = kept;
        both.bookmarks_bar = true;
        assert_eq!(refresh(&mut shown, both.clone()), Change::Bar);
        assert_eq!(shown, both);
        // The keys do not follow the page.
        assert_eq!(MenuModel::off().key_flags(), shown.key_flags());
    }

    /// The bookmarks are searched once for a page, not for every change of the browser.
    #[test]
    fn the_kept_page_is_looked_up_only_when_the_page_or_the_bookmarks_change() {
        let mut st = on_page("https://a.example/", "https://a.example/");
        let mut kept = KeptPage::default();
        let searches = std::cell::Cell::new(0);
        let mut ask = |st: &BrowserState| {
            kept.look(st, |st| {
                searches.set(searches.get() + 1);
                st.kept_page().is_some()
            })
        };
        for title in ["a", "b", "c"] {
            st.strip.tabs[0].title = title.to_owned();
            st.history_rev += 1;
            assert!(ask(&st));
        }
        assert_eq!(searches.get(), 1);
        st.strip.tabs[0].url = Some(SiteUrl::parse("https://b.example/").unwrap());
        assert!(!ask(&st));
        assert_eq!(searches.get(), 2);
        // The page is bookmarked now.
        st.apply(&emblem_domain::Event::BookmarksChanged(Box::new({
            let mut tree = st.bookmarks.clone();
            tree.add(
                emblem_domain::BookmarkTree::ROOT,
                "B",
                &SiteUrl::parse("https://b.example/").unwrap(),
            )
            .unwrap();
            tree
        })));
        assert!(ask(&st));
        assert_eq!(searches.get(), 3);
        // Nothing to search for in a private tab or on a blank one.
        st.strip.tabs[0].private = true;
        assert!(!ask(&st));
        st.strip.tabs[0].private = false;
        st.strip.tabs[0].url = None;
        assert!(!ask(&st));
        assert_eq!(searches.get(), 3);
    }

    /// The tree of the View menu (or another) of the bar for `state`.
    fn menu_tree(state: &BrowserState, name: &str) -> Vec<String> {
        let lines = tree(&bar(state));
        let head = lines
            .iter()
            .position(|l| *l == format!("# {name}"))
            .unwrap();
        lines[head + 1..]
            .iter()
            .take_while(|l| !l.starts_with("# "))
            .cloned()
            .collect()
    }

    #[test]
    fn the_view_menu_says_what_the_sidebar_and_tabs_keys_do_now() {
        let mut st = plain();
        let first_two = |st: &BrowserState| menu_tree(st, "View")[..2].to_vec();
        assert_eq!(
            first_two(&st),
            [
                "Hide Sidebar = window.toggleSidebar",
                "Move Tabs to the Top = window.toggleTabsPosition"
            ]
        );
        st.sidebar_folded = true;
        assert_eq!(first_two(&st)[0], "Show Sidebar = window.toggleSidebar");
        // Top mode: no sidebar to show or hide, so the neutral words; the tabs go to the sidebar.
        st.settings.tabs_position = TabsPosition::Top;
        assert_eq!(
            first_two(&st),
            [
                "Show or Hide Sidebar = window.toggleSidebar",
                "Move Tabs to the Sidebar = window.toggleTabsPosition"
            ]
        );
        st.sidebar_folded = false;
        assert_eq!(
            first_two(&st)[0],
            "Show or Hide Sidebar = window.toggleSidebar"
        );
    }

    #[test]
    fn show_bookmarks_bar_is_checked_by_the_flag_and_turns_it_the_other_way() {
        let registry = Registry::build(cmds::all()).unwrap();
        let set = registry.get("settings.set").unwrap();
        let mut st = plain();
        for on in [false, true] {
            st.settings.flags.bookmarks_bar = on;
            let lines = menu_tree(&st, "Bookmarks");
            let check = if on { " [x]" } else { "" };
            assert_eq!(
                lines[2],
                format!(
                    "Show Bookmarks Bar = settings.set {{\"key\":\"flags.bookmarks_bar\",\"value\":{}}}{check}",
                    !on
                )
            );
            let params = MenuModel::of(&st).bookmarks_bar_params();
            assert_eq!(
                params,
                json!({ "key": "flags.bookmarks_bar", "value": !on })
            );
            assert!(set.check_params(&params).is_ok(), "{params}");
        }
    }

    #[test]
    fn the_inspector_and_search_tabs_items_show_only_with_their_flags() {
        let mut st = plain();
        let has = |st: &BrowserState, menu: &str, name: &str| {
            menu_tree(st, menu).iter().any(|l| l.starts_with(name))
        };
        for name in ["Web Inspector", "JavaScript Console", "Inspect Element"] {
            assert!(!has(&st, "View", name), "{name} with the flag off");
        }
        assert!(!has(&st, "Tabs", "Search Tabs"));
        st.settings.flags.web_inspector = true;
        let view = menu_tree(&st, "View");
        assert_eq!(
            view[view.len() - 4..],
            [
                "-".to_owned(),
                r#"Web Inspector = page.inspect {"panel":"inspector"}"#.to_owned(),
                r#"JavaScript Console = page.inspect {"panel":"console"}"#.to_owned(),
                r#"Inspect Element = page.inspect {"panel":"element"}"#.to_owned(),
            ]
        );
        assert!(!has(&st, "Tabs", "Search Tabs"), "one flag, not the other");
        st.settings.flags.web_inspector = false;
        st.settings.flags.tab_switching = true;
        let tabs = menu_tree(&st, "Tabs");
        let at = tabs
            .iter()
            .position(|l| l.starts_with("Previous Tab"))
            .unwrap();
        assert_eq!(tabs[at + 1], "Search Tabs… = emblem::SearchTabs");
        assert!(!has(&st, "View", "Web Inspector"));
    }

    /// #29: with `several_windows` off, or in an app that draws one window, the bar is today's, line
    /// for line; with it on, three items come (and one separator), the key and the Dock's item.
    #[test]
    fn the_window_items_show_only_with_several_windows() {
        let was: Vec<String> = TODAYS_MENUS.iter().map(|l| (*l).to_owned()).collect();
        let mut on = plain();
        on.settings.flags.several_windows = true;
        assert_eq!(tree(&bar(&on)), was, "the app draws one window");
        assert!(!MenuModel::of(&on).key_flags().several_windows);
        assert!(dock_menu_for(&MenuModel::of(&on)).is_empty());
        on.windows.host = true;
        let file = menu_tree(&on, "File");
        let at = |words: &str| file.iter().position(|l| l.starts_with(words)).unwrap();
        assert_eq!(at("New Window = window.new") + 1, at("New Tab = "));
        assert_eq!(
            at("Reopen Closed Tab = ") + 1,
            at("Reopen Closed Window = window.reopen")
        );
        assert!(
            menu_tree(&on, "Tabs")
                .contains(&"Move Tab to New Window = tab.moveToWindow".to_owned())
        );
        assert_eq!(tree(&bar(&on)).len(), was.len() + 4);
        assert!(MenuModel::of(&on).key_flags().several_windows);
        assert_eq!(dock_menu_for(&MenuModel::of(&on)).len(), 1);
    }

    /// #28: with `split_view` off the bar is today's, line for line; with it on, Tabs has the
    /// seven split items in order after Search Tabs…'s group, then a separator, and nothing else
    /// of the bar changes.
    #[test]
    fn the_split_items_show_only_with_split_view() {
        let off = plain();
        let was: Vec<String> = TODAYS_MENUS.iter().map(|l| (*l).to_owned()).collect();
        assert_eq!(tree(&bar(&off)), was);
        let mut on = off.clone();
        on.settings.flags.split_view = true;
        let tabs = menu_tree(&on, "Tabs");
        let at = tabs
            .iter()
            .position(|l| l.starts_with("Previous Tab"))
            .unwrap();
        assert_eq!(
            tabs[at + 1..at + 11],
            [
                "-",
                r#"Split Current Page = split.open"#,
                r#"Focus Left Page = split.focus {"side":"left"}"#,
                r#"Focus Right Page = split.focus {"side":"right"}"#,
                r#"Focus Other Page = split.focus {"side":"other"}"#,
                "Swap Pages = split.swap",
                "Rotate Split = split.rotate",
                "Separate Split Tabs = split.separate",
                "Close Both Pages = split.closeBoth",
                "-",
            ]
            .map(str::to_owned)
        );
        assert_eq!(tabs[at + 11], r#"Tab 1 = tab.selectIndex {"index":1}"#);
        // Only Tabs grew, by nine lines (eight items and a separator).
        let with = tree(&bar(&on));
        assert_eq!(with.len(), was.len() + 9);
        let without_split: Vec<String> = with
            .iter()
            .filter(|l| !l.contains("split."))
            .cloned()
            .collect();
        let mut expected = was.clone();
        let sep = expected
            .iter()
            .position(|l| l.starts_with("Previous Tab"))
            .unwrap();
        expected.insert(sep + 1, "-".to_owned());
        assert_eq!(without_split, expected);
        // The model shows it, rebuilds the bar for it, and binds its keys.
        assert!(MenuModel::of(&on).split_on);
        assert_ne!(MenuModel::of(&on), MenuModel::of(&off));
        assert!(MenuModel::of(&on).key_flags().split_view);
        assert!(!MenuModel::of(&off).key_flags().split_view);
        // With a Rows split on screen, Focus Left/Right become Focus Top/Bottom (same commands).
        let mut stacked = on.clone();
        stacked.apply(&emblem_domain::Event::TabOpened(emblem_domain::Tab::new(
            emblem_primitives::TabId(1),
            emblem_primitives::Millis(1),
        )));
        stacked.apply(&emblem_domain::Event::TabOpened(emblem_domain::Tab::new(
            emblem_primitives::TabId(2),
            emblem_primitives::Millis(2),
        )));
        stacked.apply(&emblem_domain::Event::SplitMade {
            left: emblem_primitives::TabId(1),
            right: emblem_primitives::TabId(2),
        });
        stacked.apply(&emblem_domain::Event::TabSelected {
            id: emblem_primitives::TabId(1),
            at: emblem_primitives::Millis(3),
        });
        stacked.apply(&emblem_domain::Event::SplitRotated {
            tab: emblem_primitives::TabId(1),
        });
        assert!(MenuModel::of(&stacked).split_rows);
        assert_ne!(MenuModel::of(&stacked), MenuModel::of(&on));
        let stacked_tree = tree(&bar(&stacked));
        let stacked_at = stacked_tree
            .iter()
            .position(|l| l.starts_with("Split Current Page"))
            .unwrap();
        assert_eq!(
            stacked_tree[stacked_at + 1..stacked_at + 3],
            [
                r#"Focus Top Page = split.focus {"side":"left"}"#,
                r#"Focus Bottom Page = split.focus {"side":"right"}"#,
            ]
            .map(str::to_owned)
        );
        let chords = |st: &BrowserState| -> Vec<&'static str> {
            crate::app::global_bindings_for(&Keymap::default(), &MenuModel::of(st).key_flags())
                .into_iter()
                .map(|(accelerator, _)| accelerator)
                .collect()
        };
        for chord in ["cmd-alt-n", "ctrl-left", "ctrl-right"] {
            assert!(
                !chords(&off).contains(&chord),
                "{chord} bound with the flag off"
            );
            assert!(
                chords(&on).contains(&chord),
                "{chord} not bound with the flag on"
            );
        }
    }

    #[test]
    fn the_p3e_words_and_flags_rebuild_the_bar_and_nothing_else_does() {
        let base = plain();
        let shown = MenuModel::of(&base);
        let mut busy = base.clone();
        busy.strip.tabs.push(Tab::new(TabId(7), Millis(0)));
        busy.history_rev += 5;
        assert_eq!(MenuModel::of(&busy), shown);
        let changes: [fn(&mut BrowserState); 5] = [
            |st| st.sidebar_folded = true,
            |st| st.settings.tabs_position = TabsPosition::Top,
            |st| st.settings.flags.bookmarks_bar = true,
            |st| st.settings.flags.web_inspector = true,
            |st| st.settings.flags.tab_switching = true,
        ];
        for (n, change) in changes.iter().enumerate() {
            let mut st = base.clone();
            change(&mut st);
            assert_ne!(MenuModel::of(&st), shown, "change {n}");
        }
        // The keys follow the two flags that gate them (and `spaces`), not the words.
        let mut st = base.clone();
        st.sidebar_folded = true;
        assert_eq!(MenuModel::of(&st).key_flags(), shown.key_flags());
        st.settings.flags.tab_switching = true;
        assert!(MenuModel::of(&st).key_flags().tab_switching);
    }

    #[test]
    fn the_app_menu_has_exactly_the_standard_entries_in_order() {
        assert_eq!(
            lines(&menu_named("Emblem")),
            [
                "About Emblem",
                "Welcome\u{2026}",
                "Check for Updates\u{2026}",
                "-",
                "Settings\u{2026}",
                "Passwords\u{2026}",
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

    /// Issue #4: Emblem > Welcome… opens the Welcome page, right after About, with no key.
    #[test]
    fn welcome_is_in_the_emblem_menu_after_about() {
        let app = tree(&menus()[..1]);
        let about = app.iter().position(|l| l == "About Emblem = emblem::About");
        let welcome = app
            .iter()
            .position(|l| l == "Welcome\u{2026} = page.open {\"page\":\"welcome\"}");
        assert_eq!(welcome, about.map(|i| i + 1), "{app:?}");
        // Nothing binds a key to it.
        let action = RunCommand {
            id: "page.open",
            params: Some(WELCOME_PARAMS),
        };
        assert!(
            !global_bindings(&Keymap::default())
                .iter()
                .any(|(_, a)| a.partial_eq(&action)),
            "Welcome… has a key"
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
                "Tabs",
                "Bookmarks",
                "History",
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
                "Open Location\u{2026}",
                "-",
                "Close Tab",
                "Close Window",
                "-",
                "Share\u{2026}",
                "Save Page As\u{2026}",
                "Export as PDF\u{2026}",
                "Print\u{2026}",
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
            .take(11)
            .rev()
            .map(String::as_str)
            .collect();
        assert_eq!(
            tail,
            [
                "-",
                "Pin or Unpin Tab",
                "Rename Tab\u{2026}",
                "Duplicate Tab",
                "Copy Address",
                "Copy as Markdown Link",
                "Paste and Go",
                "-",
                "Close Other Tabs",
                "Mute or Unmute Tab",
                "Stop Sound in Tab",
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
            ("Mute or Unmute Tab", "tab.mute", None),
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
        let mut names: Vec<String> = all_action_items()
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

    /// The keys that have no menu item, by design: the recent-tab switcher (⌃Tab, ⌃⇧Tab with
    /// `tab_switching` on), which Search has no item for either (a menu click cannot hold ⌃).
    fn no_item_by_design(action: &dyn gpui::Action) -> bool {
        action.partial_eq(&crate::app::RecentTab) || action.partial_eq(&crate::app::RecentTabBack)
    }

    #[test]
    fn every_shortcut_is_a_menu_item() {
        // Today's bar and the one with every flag on: ctrl-1 to ctrl-9, ⌘K and the inspector's keys
        // are items of the second.
        let items = all_action_items();
        for (accelerator, action) in global_bindings(&Keymap::default()) {
            if no_item_by_design(action.as_ref()) {
                continue;
            }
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
        for (menu, name, action) in all_action_items() {
            let keyed = bindings
                .iter()
                .any(|(_, bound)| menu_form(bound.boxed_clone()).partial_eq(action.as_ref()));
            // A space beyond the ninth, a profile and a space to move a tab to are named by their
            // id at run time: none has a key.
            let by_name = action.as_any().downcast_ref::<RunCommandWith>().is_some();
            let by_design = by_name || unkeyed.iter().any(|a| a.partial_eq(action.as_ref()));
            assert!(
                keyed != by_design,
                "{menu} > {name}: keyed {keyed}, listed as having none {by_design}"
            );
        }
    }

    #[test]
    fn no_chord_is_bound_twice_across_the_menus() {
        // For each combination of the flags that gate a key.
        for bits in 0..32_u8 {
            let flags = Flags {
                spaces: bits & 1 != 0,
                web_inspector: bits & 2 != 0,
                tab_switching: bits & 4 != 0,
                split_view: bits & 8 != 0,
                several_windows: bits & 16 != 0,
                ..Flags::default()
            };
            let bindings = crate::app::global_bindings_for(&Keymap::default(), &flags);
            let mut chords: Vec<&str> = bindings
                .iter()
                .map(|(accelerator, _)| *accelerator)
                .collect();
            let all = chords.len();
            chords.sort_unstable();
            chords.dedup();
            assert_eq!(chords.len(), all, "{flags:?}");
        }
    }

    #[test]
    fn next_and_previous_tab_show_the_mac_chords_and_keep_control_tab() {
        // With `tab_switching` off (by default): ⌃Tab is the next tab, as before P3e.
        let bindings = crate::app::global_bindings_for(&Keymap::default(), &Flags::default());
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
            "tab.stopCapture",
            "Stop beside what uses the camera, the microphone or the screen, in the toolbar",
        ),
        (
            "bookmark.export",
            "the Bookmarks page (it runs the file panel)",
        ),
        (
            "bookmark.import",
            "the Bookmarks page (it runs the file panel)",
        ),
        (
            "bookmark.edit",
            "the edit card (Edit Bookmark\u{2026}, and Edit\u{2026} on the Bookmarks page)",
        ),
        ("bookmark.move", "the Bookmarks page"),
        ("bookmark.newFolder", "the Bookmarks page"),
        ("bookmark.remove", "the Bookmarks page"),
        ("bookmark.rename", "the Bookmarks page"),
        ("curtain.remove", "the Hidden page"),
        (
            "data.clear",
            "the History page's Clear\u{2026}, with the history",
        ),
        ("dialog.answer", "the banner a page's dialog puts up"),
        ("download.cancel", "the Downloads page"),
        ("download.clear", "the Downloads page"),
        ("download.keep", "the Downloads page"),
        ("download.openInEdge", "the Downloads page"),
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
        ("shield.pause", "nothing yet: no control runs it"),
        ("tab.move", "dragging a tab"),
        ("tab.navigate", "the address field"),
        ("tab.select", "clicking a tab"),
        ("zoom.clear", "the Settings page, Zoomed sites"),
        ("zoom.remove", "the Settings page, Zoomed sites"),
        // P4: the vault's, from the offer list, the save prompt and the Passwords page (R7: a
        // click with its gesture, never a key).
        ("vault.add", "the Passwords page's Add"),
        ("vault.answerPrompt", "the save prompt's buttons"),
        ("vault.closeOffer", "Esc or a click outside the offer list"),
        ("vault.copyPassword", "the Passwords page"),
        ("vault.copyUsername", "the Passwords page"),
        ("vault.delete", "the Passwords page (it asks first)"),
        ("vault.edit", "the Passwords page's Edit"),
        ("vault.fill", "a click on an account in the offer list"),
        ("vault.import", "the Passwords page's Import\u{2026}"),
        ("vault.load", "opening the Passwords page"),
        ("vault.removeNever", "the Passwords page's Never list"),
        ("vault.reveal", "the Passwords page's Show"),
        (
            "update.install",
            "the Settings page, by design: never a key press mid-session",
        ),
        ("window.setSidebarWidth", "dragging the sidebar's edge"),
        ("window.setNewTab", "the new-tab page's Customize drawer"),
        // #29.
        ("window.focus", "clicking in a window, and the Window menu"),
        (
            "window.close",
            "Close Window and the red button (`ui::windows::close`)",
        ),
        ("window.setFrame", "moving and resizing a window"),
        // #28: the divider between the two pages of a split (a drag; a double-click evens it).
        (
            "split.join",
            "dragging a tab onto another tab's row in the sidebar",
        ),
        ("split.resize", "dragging the divider between the two pages"),
    ];

    /// P5's: the space and profile commands that no menu item runs. Each is a window command (S1
    /// and S3 are merged), and the test checks every line.
    const SPACES_NOT_IN_THE_MENUS: &[(&str, &str)] = &[
        ("space.delete", "the sidebar foot's right-click menu"),
        ("space.move", "dragging a space in the sidebar foot"),
        ("space.setIcon", "the sidebar foot's right-click menu"),
        (
            "space.setAccent",
            "the space menu's Colour card, and the New Space and Rename cards (P6)",
        ),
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
        // (Pin or Unpin runs `tab.pin`, Find runs `page.find` and `page.findEnd`; the five items
        // that open a card end in the card's command, and a space or profile named at run time is
        // `RunCommandWith`). The flag-on bar is read too.
        let mut reached: Vec<String> = Vec::new();
        for (_, _, action) in all_action_items() {
            if let Some(command) = action.as_any().downcast_ref::<RunCommand>() {
                reached.push(command.id.to_owned());
            }
            if let Some(command) = action.as_any().downcast_ref::<RunCommandWith>() {
                reached.push(command.id.to_owned());
            }
            if let Some(card) = action.as_any().downcast_ref::<OpenSpaceCard>() {
                reached.push(
                    match card.kind {
                        CardKind::NewSpace => "space.new",
                        CardKind::RenameSpace => "space.rename",
                        CardKind::NewProfile => "profile.new",
                        CardKind::RenameProfile => "profile.rename",
                        CardKind::DeleteProfile => "profile.delete",
                    }
                    .to_owned(),
                );
            }
            if action.partial_eq(&TogglePin) {
                reached.push("tab.pin".to_owned());
            }
            if action.partial_eq(&RenameTab) {
                reached.push("tab.rename".to_owned());
            }
            if action.partial_eq(&FindOpen) {
                reached.extend(["page.find".to_owned(), "page.findEnd".to_owned()]);
            }
        }
        let listed_somewhere = |id: &str| {
            NOT_IN_THE_MENUS
                .iter()
                .chain(SPACES_NOT_IN_THE_MENUS)
                .any(|(listed, _)| *listed == id)
        };
        for id in &on_window {
            let listed = listed_somewhere(id);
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
        for (id, _) in SPACES_NOT_IN_THE_MENUS {
            assert!(on_window.contains(id), "{id} is not a window command");
        }
    }
}
