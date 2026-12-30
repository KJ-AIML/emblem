//! The App Menu (Option A, P7 S4): a clickable Emblem header button (`[Peel] Emblem ⌄`, or the
//! current space name when `spaces` is on) at the top-left of the sidebar, the same look and the
//! same menu on both OSes (`D-01`); on Windows it takes the place of the Mac's lights, and a compact
//! Peel trigger stands in for it in the toolbar / top strip when the sidebar is folded or tabs are
//! on top.
//!
//! Pressing the trigger opens a `WinMenuPanel` inside an `Overlay` child window (so it floats
//! cleanly above the page view and is never clipped by a narrow sidebar) exposing New Tab, Private
//! Tab, Reopen Closed Tab, History, Bookmarks, Downloads, Find, Zoom, Sidebar/Tabs layout toggles,
//! Spaces & Profiles (respecting R6), Settings, Welcome, and Quit. Only the shortcut hints differ:
//! they are read from the OS's own keymap and written the way that OS writes them (`Ctrl+Shift+N`,
//! `⇧⌘N`). The Mac keeps its system menu bar too.
//!
//! Pure data and geometry (`header_label`, `rows_for_chrome`, `estimated_height`,
//! `clamp_menu_rect`) are platform-independent and unit-tested on every OS.

use emblem_blueprint::{Keymap, SystemAction, WindowAction};
use emblem_domain::BrowserState;
use emblem_domain::bookmarks::page_to_keep;
use emblem_primitives::TabId;
use gpui::{
    AnyElement, App, Bounds, Context, FocusHandle, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, Pixels, Render, ScrollHandle, Subscription, Window, WindowHandle, div, point,
    prelude::*, px, size,
};
use serde_json::{Value, json};

use crate::menu::{CardKind, MenuModel};
use crate::platform::sys::trampoline;
use crate::ui::guarded;
use crate::ui::layout::Chrome;
use crate::ui::mark;
use crate::ui::popover::{self, Content, Key, Outcome, Popover, Row};
use crate::ui::space_forms::{at_profile_cap, at_space_cap};
use crate::ui::tab_row::{Look, tints};
use crate::ui::theme::Theme;
use crate::ui::window::WindowView;

/// Width of the Windows App Menu overlay panel, in logical points.
pub const MENU_W: f32 = 268.;
/// Height of the sidebar top row on Windows (aligns vertically with `CARD_TOP_GAP + TOOLBAR_H`).
pub const HEADER_ROW_H: f32 = 36.;
/// Padding above the "+ New Tab" row under the Windows sidebar header (tighter than macOS's 14 pt
/// traffic-light clearance so there is no empty gap).
pub const WIN_NEW_TAB_PAD_T: f32 = 6.;
/// Margin kept between the menu overlay and the main window's edges.
const EDGE_MARGIN: f32 = 8.;
/// Minimum overlay height so even at `WINDOW_MIN_H` the scrollable menu stays usable.
const MIN_MENU_H: f32 = 160.;
/// Vertical chrome of `popover::surface` (1 pt border + 4 pt pad on top and bottom + 4 pt cushion
/// for Win32 popup client-area rounding).
const SURFACE_CHROME_H: f32 = 2. * (popover::PAD + 1.) + 4.;

/// What choosing a row in the Windows App Menu executes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuAction {
    /// An engine command dispatched via `Browser::ui(id, params)`.
    Command { id: &'static str, params: Value },
    /// Opens the in-page Find bar (`Ctrl+F`).
    FindOpen,
    /// Pins or unpins the selected tab (`tab.pin` / `tab.unpin`, parity `G-07`).
    TogglePin,
    /// Enters inline Rename Tab mode for `TabId` (`tab.rename`, parity `G-07`).
    RenameTab(TabId),
    /// Opens a space/profile creation card in the sidebar foot (`New Profile…`, `New Space…`).
    OpenCard(CardKind),
    /// Quits Emblem cleanly (`Ctrl+Shift+Q`).
    Quit,
}

impl MenuAction {
    fn cmd(id: &'static str) -> MenuAction {
        MenuAction::Command {
            id,
            params: json!({}),
        }
    }

    fn cmd_with(id: &'static str, params: Value) -> MenuAction {
        MenuAction::Command { id, params }
    }
}

/// The label shown next to the Peel mark in the sidebar's top-row button: the current space name
/// when `spaces` is enabled and non-empty, otherwise `"Emblem"`.
pub fn header_label(state: &BrowserState) -> &str {
    if state.settings.flags.spaces {
        let name = state.spaces.current_space().name.as_str();
        if !name.is_empty() {
            return name;
        }
    }
    "Emblem"
}

/// Formats a canonical lowercase accelerator string from `Keymap::for_pc()` into a Windows menu
/// shortcut label (e.g. `"ctrl-shift-n"` -> `"Ctrl+Shift+N"`, `"ctrl-+"` -> `"Ctrl++"`,
/// `"ctrl--"` -> `"Ctrl+-"`, `"alt-1"` -> `"Alt+1"`).
pub fn format_pc_accel(accel: &str) -> String {
    let mut parts: Vec<String> = Vec::with_capacity(4);
    let mut rest = accel;
    for (prefix, label) in [
        ("cmd-", "Cmd"),
        ("ctrl-", "Ctrl"),
        ("alt-", "Alt"),
        ("shift-", "Shift"),
    ] {
        if let Some(next) = rest.strip_prefix(prefix) {
            parts.push(label.to_owned());
            rest = next;
        }
    }
    let key = match rest {
        "left" => "Left".to_owned(),
        "right" => "Right".to_owned(),
        "up" => "Up".to_owned(),
        "down" => "Down".to_owned(),
        "tab" => "Tab".to_owned(),
        "backspace" => "Backspace".to_owned(),
        "enter" => "Enter".to_owned(),
        "escape" => "Esc".to_owned(),
        k if k.len() == 1 => k.to_ascii_uppercase(),
        k if k.starts_with('f') && k.len() > 1 && k.bytes().skip(1).all(|b| b.is_ascii_digit()) => {
            k.to_ascii_uppercase()
        }
        k => k.to_owned(),
    };
    parts.push(key);
    parts.join("+")
}

/// Formats a canonical lowercase accelerator string from the Mac keymap the way the Mac writes a
/// shortcut: the modifiers in the order ⌃⌥⇧⌘, then the key (`"cmd-shift-n"` -> `"⇧⌘N"`,
/// `"cmd-left"` -> `"⌘←"`, `"cmd-,"` -> `"⌘,"`).
pub fn format_mac_accel(accel: &str) -> String {
    let (mut ctrl, mut alt, mut shift, mut cmd) = (false, false, false, false);
    let mut rest = accel;
    loop {
        if let Some(next) = rest.strip_prefix("cmd-") {
            cmd = true;
            rest = next;
        } else if let Some(next) = rest.strip_prefix("ctrl-") {
            ctrl = true;
            rest = next;
        } else if let Some(next) = rest.strip_prefix("alt-") {
            alt = true;
            rest = next;
        } else if let Some(next) = rest.strip_prefix("shift-") {
            shift = true;
            rest = next;
        } else {
            break;
        }
    }
    let mut out = String::new();
    for (on, glyph) in [
        (ctrl, '\u{2303}'),
        (alt, '\u{2325}'),
        (shift, '\u{21e7}'),
        (cmd, '\u{2318}'),
    ] {
        if on {
            out.push(glyph);
        }
    }
    match rest {
        "left" => out.push('\u{2190}'),
        "right" => out.push('\u{2192}'),
        "up" => out.push('\u{2191}'),
        "down" => out.push('\u{2193}'),
        "tab" => out.push('\u{21e5}'),
        "backspace" => out.push('\u{232b}'),
        "enter" => out.push('\u{21a9}'),
        "escape" => out.push('\u{238b}'),
        k if k.chars().count() == 1 => out.push_str(&k.to_uppercase()),
        k if k.starts_with('f') && k.len() > 1 && k.bytes().skip(1).all(|b| b.is_ascii_digit()) => {
            out.push_str(&k.to_ascii_uppercase());
        }
        k => out.push_str(k),
    }
    out
}

/// The keymap a menu row's hint is read from, and the way that OS writes it.
struct Hints {
    km: Keymap,
    write: fn(&str) -> String,
}

impl Hints {
    fn of(chrome: Chrome) -> Hints {
        match chrome {
            Chrome::Windows => Hints {
                km: Keymap::default().for_pc(),
                write: format_pc_accel,
            },
            Chrome::Mac => Hints {
                km: Keymap::default(),
                write: format_mac_accel,
            },
        }
    }
}

/// The first shortcut hint matching `(id, params)` (comparing parsed JSON when `params` is
/// non-empty, or `None` when empty).
fn hint_for_command(hints: &Hints, id: &str, params: &Value) -> Option<String> {
    let want_empty = params.as_object().is_some_and(serde_json::Map::is_empty);
    hints
        .km
        .bindings()
        .iter()
        .find(|b| {
            if b.id != id {
                return false;
            }
            match b.params {
                None => want_empty,
                Some(raw) => serde_json::from_str::<Value>(raw).ok().as_ref() == Some(params),
            }
        })
        .map(|b| (hints.write)(b.accel))
}

fn hint_for_window(hints: &Hints, action: WindowAction) -> Option<String> {
    hints
        .km
        .window_keys()
        .iter()
        .find(|k| k.action == action)
        .map(|k| (hints.write)(k.accel))
}

fn hint_for_system(hints: &Hints, action: SystemAction) -> Option<String> {
    hints
        .km
        .system_keys()
        .iter()
        .find(|k| k.action == action)
        .map(|k| (hints.write)(k.accel))
}

/// Builds a clickable row whose shortcut hint is derived directly from the OS's keymap (B-04).
fn item_row(km: &Hints, label: impl Into<String>, action: MenuAction) -> Row<MenuAction> {
    let hint = match &action {
        MenuAction::Command { id, params } => hint_for_command(km, id, params),
        MenuAction::FindOpen => hint_for_window(km, WindowAction::FindOpen),
        MenuAction::TogglePin | MenuAction::RenameTab(_) | MenuAction::OpenCard(_) => None,
        MenuAction::Quit => hint_for_system(km, SystemAction::Quit),
    };
    let row = Row::item(label, action);
    match hint {
        Some(h) => row.hint(h),
        None => row,
    }
}

/// The menu's rows for the OS this build runs on (`rows_for_chrome`).
pub fn rows_for(state: &BrowserState) -> Vec<Row<MenuAction>> {
    rows_for_chrome(state, Chrome::current())
}

/// Builds the ordered menu rows for `state`, deriving the shortcut hints from the keymap of
/// `chrome`'s OS (`Keymap::for_pc()` for Windows, the Mac's own for the Mac).
///
/// R6: when `flags.spaces` is off, profile/space management stays behind a Settings entry pointing
/// to `emblem://settings` instead of enabling the feature silently.
pub fn rows_for_chrome(state: &BrowserState, chrome: Chrome) -> Vec<Row<MenuAction>> {
    let model = MenuModel::of(state);
    let km = Hints::of(chrome);
    let mut rows = vec![
        item_row(&km, "New Tab", MenuAction::cmd("tab.new")),
        item_row(&km, "New Private Tab", MenuAction::cmd("tab.newPrivate")),
        item_row(&km, "Reopen Closed Tab", MenuAction::cmd("tab.reopen")),
    ];

    // Current-tab actions (parity G-07: exposes the working Mac Tabs/Edit menu commands on Windows).
    if let Some(tab) = state.strip.selected_tab() {
        let is_web = tab
            .url
            .as_ref()
            .is_some_and(|u| !u.is_internal() && !tab.is_reader());
        rows.push(Row::rule());
        rows.push(item_row(
            &km,
            if tab.pinned { "Unpin Tab" } else { "Pin Tab" },
            MenuAction::TogglePin,
        ));
        // A page that is never kept (a private tab's, R4) has no row for it.
        if page_to_keep(tab).is_ok() {
            rows.push(item_row(
                &km,
                model.page_words(),
                MenuAction::cmd("bookmark.add"),
            ));
        }
        if is_web {
            rows.push(item_row(
                &km,
                "Duplicate Tab",
                MenuAction::cmd("tab.duplicate"),
            ));
            rows.push(item_row(
                &km,
                "Rename Tab\u{2026}",
                MenuAction::RenameTab(tab.id),
            ));
            rows.push(item_row(
                &km,
                if tab.muted { "Unmute Tab" } else { "Mute Tab" },
                MenuAction::cmd("tab.mute"),
            ));
        }
        if state.strip.tabs.len() > 1 {
            rows.push(item_row(
                &km,
                "Close Other Tabs",
                MenuAction::cmd("tab.closeOthers"),
            ));
        }
        if is_web {
            rows.push(item_row(
                &km,
                "Copy Clean Link",
                MenuAction::cmd("tab.copyCleanLink"),
            ));
            rows.push(item_row(
                &km,
                "Copy as Markdown Link",
                MenuAction::cmd("tab.copyMarkdownLink"),
            ));
        }
        if state.settings.flags.spaces && !tab.private && state.spaces.list().len() > 1 {
            let current_space = state.spaces.current();
            for space in state.spaces.list() {
                if space.id != current_space {
                    rows.push(item_row(
                        &km,
                        format!("Move Tab to {}", space.name),
                        MenuAction::cmd_with("tab.moveToSpace", json!({ "space": space.id })),
                    ));
                }
            }
        }
    }

    // Split view (#28), with the flag: the Mac's Tabs items, the hints from each OS's keymap
    // ("⌥⌘N" / "Ctrl+Alt+N"; Focus Left/Right have "⌃←"/"⌃→" on the Mac, no key on a PC: D-06).
    if model.split_on {
        rows.push(Row::rule());
        rows.extend(split_rows(&km, model.split_rows));
    }

    rows.extend([
        Row::rule(),
        item_row(
            &km,
            "History",
            MenuAction::cmd_with("page.open", json!({ "page": "history" })),
        ),
        item_row(
            &km,
            "Bookmarks",
            MenuAction::cmd_with("page.open", json!({ "page": "bookmarks" })),
        ),
        item_row(
            &km,
            "Downloads",
            MenuAction::cmd_with("page.open", json!({ "page": "downloads" })),
        ),
        Row::rule(),
        item_row(&km, "Find on Page\u{2026}", MenuAction::FindOpen),
        item_row(&km, "Print\u{2026}", MenuAction::cmd("page.print")),
        item_row(
            &km,
            "Zoom In",
            MenuAction::cmd_with("page.zoom", json!({ "step": "in" })),
        ),
        item_row(
            &km,
            "Zoom Out",
            MenuAction::cmd_with("page.zoom", json!({ "step": "out" })),
        ),
        item_row(
            &km,
            "Actual Size",
            MenuAction::cmd_with("page.zoom", json!({ "step": "reset" })),
        ),
        Row::rule(),
        item_row(
            &km,
            model.sidebar_words(),
            MenuAction::cmd("window.toggleSidebar"),
        ),
        item_row(
            &km,
            model.tabs_position_words(),
            MenuAction::cmd("window.toggleTabsPosition"),
        ),
        Row::item(
            "Show Bookmarks Bar",
            MenuAction::cmd_with("settings.set", model.bookmarks_bar_params()),
        )
        .checked(model.bookmarks_bar),
        Row::rule(),
    ]);

    if state.settings.flags.spaces {
        let current_profile = state.profiles.current();
        let current_name = state.profiles.current_profile().name.as_str();
        rows.push(Row::status(format!("Profile: {current_name}")));
        if state.profiles.list().len() > 1 {
            for profile in state.profiles.list() {
                rows.push(
                    Row::item(
                        profile.name.clone(),
                        MenuAction::cmd_with(
                            "profile.switch",
                            json!({ "profile": profile.id.as_str() }),
                        ),
                    )
                    .checked(&profile.id == current_profile),
                );
            }
        }
        if !at_profile_cap(state) {
            rows.push(Row::item(
                "New Profile\u{2026}",
                MenuAction::OpenCard(CardKind::NewProfile),
            ));
        }
        if !at_space_cap(state) {
            rows.push(Row::item(
                "New Space\u{2026}",
                MenuAction::OpenCard(CardKind::NewSpace),
            ));
        }
    } else {
        rows.push(Row::status("Spaces & Profiles (Off)"));
        rows.push(Row::item(
            "Enable Spaces & Profiles\u{2026}",
            MenuAction::cmd_with("page.open", json!({ "page": "settings" })),
        ));
    }

    rows.push(Row::rule());
    rows.push(item_row(
        &km,
        "Settings\u{2026}",
        MenuAction::cmd_with("page.open", json!({ "page": "settings" })),
    ));
    rows.push(Row::item(
        "Welcome\u{2026}",
        MenuAction::cmd_with("page.open", json!({ "page": "welcome" })),
    ));
    rows.push(item_row(&km, "Quit Emblem", MenuAction::Quit));

    rows
}

/// The split-view rows (#28), in the Mac Tabs menu's order. Always enabled: without a pair on
/// screen they answer "No split view on screen."
fn split_rows(km: &Hints, rows: bool) -> [Row<MenuAction>; 8] {
    let (first, second) = crate::menu::split_focus_labels(rows);
    [
        item_row(km, "Split Current Page", MenuAction::cmd("split.open")),
        item_row(
            km,
            first,
            MenuAction::cmd_with("split.focus", json!({ "side": "left" })),
        ),
        item_row(
            km,
            second,
            MenuAction::cmd_with("split.focus", json!({ "side": "right" })),
        ),
        item_row(
            km,
            "Focus Other Page",
            MenuAction::cmd_with("split.focus", json!({ "side": "other" })),
        ),
        item_row(km, "Swap Pages", MenuAction::cmd("split.swap")),
        item_row(km, "Rotate Split", MenuAction::cmd("split.rotate")),
        item_row(km, "Separate Split Tabs", MenuAction::cmd("split.separate")),
        item_row(km, "Close Both Pages", MenuAction::cmd("split.closeBoth")),
    ]
}

/// Natural height of `rows` inside a `popover::surface`.
pub fn estimated_height(rows: &[Row<MenuAction>]) -> f32 {
    let body: f32 = rows.iter().map(Row::height).sum();
    SURFACE_CHROME_H + body
}

/// Clamps the menu overlay rectangle `(x, y, w, h)` to stay cleanly inside `(win_w, win_h)`.
pub fn clamp_menu_rect(
    anchor_x: f32,
    anchor_y: f32,
    menu_w: f32,
    menu_h: f32,
    win_w: f32,
    win_h: f32,
) -> (f32, f32, f32, f32) {
    let win_w = if win_w.is_finite() {
        win_w.max(1.)
    } else {
        1200.
    };
    let win_h = if win_h.is_finite() {
        win_h.max(1.)
    } else {
        800.
    };
    let w = menu_w.min((win_w - 2. * EDGE_MARGIN).max(160.));
    let x = anchor_x
        .max(EDGE_MARGIN)
        .min((win_w - w - EDGE_MARGIN).max(EDGE_MARGIN));
    let y = anchor_y
        .max(EDGE_MARGIN)
        .min((win_h - MIN_MENU_H - EDGE_MARGIN).max(EDGE_MARGIN));
    let avail_h = (win_h - y - EDGE_MARGIN).max(MIN_MENU_H);
    let h = menu_h.min(avail_h).max(popover::ROW_H + SURFACE_CHROME_H);
    (x, y, w, h)
}

/// Converts clamped coordinates to GPUI `Bounds<Pixels>`.
pub fn overlay_bounds(
    anchor_x: f32,
    anchor_y: f32,
    rows: &[Row<MenuAction>],
    window_size: (f32, f32),
) -> Bounds<Pixels> {
    let (x, y, w, h) = clamp_menu_rect(
        anchor_x,
        anchor_y,
        MENU_W,
        estimated_height(rows),
        window_size.0,
        window_size.1,
    );
    Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
}

/// Sidebar header button (`[Peel] Emblem ⌄`, or current space name) rendered at the top-left of the
/// Windows sidebar in place of the Mac's lights; the look is the sidebar's (`sidebar::header_button`),
/// which the Mac draws too, after its lights.
pub fn header_button(
    label: &str,
    swap: Option<crate::ui::sidebar::NameSwap>,
    open: bool,
    theme: Theme,
    on_press: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    crate::ui::sidebar::header_button_swapping(
        "win-menu-header",
        label,
        swap,
        open,
        theme,
        None,
        on_press,
    )
}

/// Compact Peel menu button (28×28 pt) rendered at the left edge of the toolbar when the Windows
/// sidebar is folded, or at the left of the top tab strip in Tabs-on-Top mode.
pub fn compact_button(
    open: bool,
    theme: Theme,
    on_press: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let pills = tints(Look::Side, theme);
    div()
        .id("win-menu-compact")
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(28.))
        .rounded(px(6.))
        .when(open, |d| d.bg(pills.selected))
        .when(!open, |d| d.hover(|s| s.bg(pills.hover)))
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            trampoline::guard(|| on_press(window, cx));
        })
        .child(mark::mark(px(16.), theme.dark))
        .into_any_element()
}

/// GPUI view hosted inside an owned `Overlay<WinMenuPanel>` popup window so the menu floats above
/// WebView2 and supports mouse hover/click as well as Up/Down/Home/End/Enter/Esc keyboard control.
pub struct WinMenuPanel {
    pop: Popover<MenuAction, ()>,
    scroll: ScrollHandle,
    focus: FocusHandle,
    main: Option<WindowHandle<WindowView>>,
    width: f32,
    max_h: f32,
    _activation: Subscription,
    _focus_out: Subscription,
}

impl WinMenuPanel {
    pub fn new(
        main: Option<WindowHandle<WindowView>>,
        window: &mut Window,
        cx: &mut Context<WinMenuPanel>,
    ) -> WinMenuPanel {
        let focus = cx.focus_handle();
        let activation = cx.observe_window_activation(window, |this, window, cx| {
            trampoline::guard(|| {
                if !window.is_window_active() && this.pop.is_open() {
                    this.dismiss(false, cx);
                }
            });
        });
        let focus_out = cx.on_focus_out(&focus, window, |this, _, _, cx| {
            trampoline::guard(|| {
                if this.pop.is_open() {
                    this.dismiss(false, cx);
                }
            });
        });
        WinMenuPanel {
            pop: Popover::default(),
            scroll: ScrollHandle::new(),
            focus,
            main,
            width: MENU_W,
            max_h: 460.,
            _activation: activation,
            _focus_out: focus_out,
        }
    }

    /// Populates fresh menu rows and focuses the overlay for keyboard navigation.
    pub fn set_menu(
        &mut self,
        rows: Vec<Row<MenuAction>>,
        width: f32,
        max_h: f32,
        window: &mut Window,
        cx: &mut Context<WinMenuPanel>,
    ) {
        self.width = width;
        self.max_h = max_h;
        self.pop.open_menu(0., rows);
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Clears internal menu state when the main window hides the overlay.
    pub fn clear(&mut self, cx: &mut Context<WinMenuPanel>) {
        if self.pop.close() {
            cx.notify();
        }
    }

    fn dismiss(&mut self, return_focus_to_page: bool, cx: &mut Context<WinMenuPanel>) {
        self.pop.close();
        cx.notify();
        if let Some(main) = self.main {
            cx.defer(move |cx| {
                let _gone = main.update(cx, |root, window, cx| {
                    root.close_win_menu(return_focus_to_page, Some(window), cx);
                });
            });
        }
    }

    fn run_action(&mut self, action: MenuAction, cx: &mut Context<WinMenuPanel>) {
        self.pop.close();
        cx.notify();
        if let Some(main) = self.main {
            cx.defer(move |cx| {
                let _gone = main.update(cx, |root, window, cx| {
                    root.run_win_menu_action(action, window, cx);
                });
            });
        }
    }

    fn key_down(&mut self, event: &KeyDownEvent, cx: &mut Context<WinMenuPanel>) {
        let Some(key) = Key::named(event.keystroke.key.as_str()) else {
            return;
        };
        match self.pop.key(key) {
            Outcome::Nothing => {}
            Outcome::Moved => {
                if let Some(i) = self.pop.focus() {
                    self.scroll.scroll_to_item(i);
                }
                cx.notify();
            }
            Outcome::Closed => self.dismiss(true, cx),
            Outcome::Picked(action) => self.run_action(action, cx),
        }
    }
}

impl Render for WinMenuPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::for_appearance(window.appearance());
        let vp = window.viewport_size();
        let vp_w = f32::from(vp.width).max(1.);
        let vp_h = f32::from(vp.height).max(1.);
        let fit_w = self.width.min(vp_w);
        let fit_h = self.max_h.min(vp_h);
        let surface = popover::surface(fit_w, fit_h, theme).w_full().h_full();
        let Some(Content::Menu { rows, .. }) = self.pop.content() else {
            return div().size_full().into_any_element();
        };
        let body = popover::menu(
            rows,
            self.pop.focus(),
            theme,
            &self.scroll,
            fit_h,
            |i, row| {
                row.on_mouse_move(cx.listener(guarded(
                    move |this: &mut WinMenuPanel,
                          _: &MouseMoveEvent,
                          _: &mut Window,
                          cx: &mut Context<WinMenuPanel>| {
                        if this.pop.hover(i) {
                            cx.notify();
                        }
                    },
                )))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(guarded(
                        move |this: &mut WinMenuPanel,
                              _: &MouseDownEvent,
                              _: &mut Window,
                              cx: &mut Context<WinMenuPanel>| {
                            if let Some(action) = this.pop.pick(i) {
                                this.run_action(action, cx);
                            }
                            cx.stop_propagation();
                        },
                    )),
                )
            },
        );
        surface
            .id("win-app-menu-surface")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(guarded(
                |this: &mut WinMenuPanel,
                 e: &KeyDownEvent,
                 _: &mut Window,
                 cx: &mut Context<WinMenuPanel>| {
                    this.key_down(e, cx);
                },
            )))
            .child(body)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use emblem_blueprint::TabsPosition;
    use emblem_domain::{Profile, Profiles};
    use emblem_engine::{Registry, cmds};
    use emblem_primitives::ProfileId;

    /// The rows for the Windows App Menu (PC keymap, `Ctrl+…` hints).
    fn windows_rows(state: &BrowserState) -> Vec<Row<MenuAction>> {
        rows_for_chrome(state, Chrome::Windows)
    }

    /// `D-01`: the Mac writes a shortcut as ⌃⌥⇧⌘ and the key, and its menu rows carry the Mac
    /// keymap's own shortcuts, not the PC's; the rows themselves are Windows' rows.
    #[test]
    fn the_mac_app_menu_is_the_same_menu_with_the_mac_keymaps_hints() {
        assert_eq!(format_mac_accel("cmd-t"), "\u{2318}T");
        assert_eq!(format_mac_accel("cmd-shift-n"), "\u{21e7}\u{2318}N");
        assert_eq!(
            format_mac_accel("ctrl-alt-shift-cmd-k"),
            "\u{2303}\u{2325}\u{21e7}\u{2318}K"
        );
        assert_eq!(format_mac_accel("cmd-left"), "\u{2318}\u{2190}");
        assert_eq!(format_mac_accel("cmd-,"), "\u{2318},");
        assert_eq!(format_mac_accel("cmd-1"), "\u{2318}1");
        assert_eq!(format_mac_accel("f5"), "F5");
        assert_eq!(format_mac_accel("escape"), "\u{238b}");

        let st = BrowserState::default();
        let labels = |rows: Vec<Row<MenuAction>>| -> Vec<String> {
            rows.into_iter().map(|r| r.label).collect()
        };
        let mac = rows_for_chrome(&st, Chrome::Mac);
        assert_eq!(
            labels(mac.clone()),
            labels(rows_for_chrome(&st, Chrome::Windows)),
            "one menu on both OSes"
        );
        let hint_of = |label: &str| {
            mac.iter()
                .find(|r| r.label == label)
                .and_then(|r| r.hint.clone())
        };
        assert_eq!(hint_of("New Tab").as_deref(), Some("\u{2318}T"));
        assert_eq!(hint_of("Quit Emblem").as_deref(), Some("\u{2318}Q"));
        assert_eq!(hint_of("Settings\u{2026}").as_deref(), Some("\u{2318},"));
        for row in &mac {
            if let Some(h) = &row.hint {
                assert!(
                    !h.contains("Ctrl") && !h.contains("Alt+") && !h.contains('+')
                        || h == "\u{2318}+",
                    "a PC hint on the Mac: {} {h}",
                    row.label
                );
            }
        }
    }

    fn two_profiles() -> Profiles {
        Profiles::from_parts(
            vec![
                Profile {
                    id: ProfileId::personal(),
                    name: "Personal".to_owned(),
                },
                Profile {
                    id: ProfileId::parse("work").unwrap(),
                    name: "Work".to_owned(),
                },
            ],
            ProfileId::personal(),
        )
    }

    #[test]
    fn header_label_is_emblem_when_spaces_off_and_space_name_when_on() {
        let mut st = BrowserState::default();
        assert!(!st.settings.flags.spaces);
        assert_eq!(header_label(&st), "Emblem");

        st.settings.flags.spaces = true;
        let current = st.spaces.current_space().name.clone();
        assert!(!current.is_empty());
        assert_eq!(header_label(&st), current.as_str());
    }

    #[test]
    fn every_menu_command_is_registered_and_passes_its_schema() {
        let registry = Registry::build(cmds::all()).unwrap();
        let mut states = vec![BrowserState::default()];

        let mut with_spaces = BrowserState::default();
        with_spaces.settings.flags.spaces = true;
        with_spaces.settings.flags.bookmarks_bar = true;
        with_spaces.settings.tabs_position = TabsPosition::Top;
        with_spaces.sidebar_folded = true;
        with_spaces.profiles = two_profiles();
        states.push(with_spaces);

        for state in &states {
            let rows = windows_rows(state);
            let mut cmd_count = 0_usize;
            for row in &rows {
                if let Some(MenuAction::Command { id, params }) = &row.action {
                    cmd_count += 1;
                    let spec = registry
                        .get(id)
                        .unwrap_or_else(|| panic!("unregistered menu command: {id}"));
                    let err = spec.check_params(params);
                    assert!(
                        err.is_ok(),
                        "menu command {id} with {params} failed schema: {err:?}"
                    );
                }
            }
            assert!(cmd_count >= 10, "expected core commands in Windows menu");
            assert!(
                rows.iter().any(|r| {
                    r.label == "Print\u{2026}"
                        && r.hint.as_deref() == Some("Ctrl+P")
                        && r.action == Some(MenuAction::cmd("page.print"))
                }),
                "Windows menu must include Print… (Ctrl+P)"
            );
        }
    }

    #[test]
    fn spaces_flag_off_shows_enable_settings_shortcut_and_on_shows_profiles() {
        let off = BrowserState::default();
        let off_labels: Vec<String> = windows_rows(&off).into_iter().map(|r| r.label).collect();
        assert!(
            off_labels
                .iter()
                .any(|l| l.contains("Enable Spaces & Profiles"))
        );
        assert!(!off_labels.iter().any(|l| l.starts_with("New Profile")));

        let mut on = BrowserState::default();
        on.settings.flags.spaces = true;
        on.profiles = two_profiles();
        let on_rows = windows_rows(&on);
        assert!(on_rows.iter().any(|r| r.label == "Personal" && r.checked));
        assert!(on_rows.iter().any(|r| r.label == "Work" && !r.checked));
        assert!(on_rows.iter().any(|r| r.label.starts_with("New Profile")));
        assert!(on_rows.iter().any(|r| r.label.starts_with("New Space")));
    }

    #[test]
    fn dynamic_labels_follow_sidebar_tabs_position_and_bookmarks_bar() {
        let mut st = BrowserState::default();
        let rows = windows_rows(&st);
        assert!(rows.iter().any(|r| r.label == "Hide Sidebar"));
        assert!(rows.iter().any(|r| r.label == "Move Tabs to the Top"));
        assert!(
            rows.iter()
                .any(|r| r.label == "Show Bookmarks Bar" && !r.checked)
        );

        st.sidebar_folded = true;
        st.settings.flags.bookmarks_bar = true;
        let rows2 = windows_rows(&st);
        assert!(rows2.iter().any(|r| r.label == "Show Sidebar"));
        assert!(
            rows2
                .iter()
                .any(|r| r.label == "Show Bookmarks Bar" && r.checked)
        );

        st.settings.tabs_position = TabsPosition::Top;
        let rows3 = windows_rows(&st);
        assert!(rows3.iter().any(|r| r.label == "Move Tabs to the Sidebar"));
    }

    #[test]
    fn clamp_menu_rect_stays_inside_window_bounds_for_short_and_narrow_windows() {
        let (x, y, w, h) = clamp_menu_rect(6., 40., MENU_W, 480., 1200., 800.);
        assert_eq!((x, y, w, h), (8., 40., MENU_W, 480.));

        // Short minimum-height window clamps height cleanly so popover scrolls.
        let (x2, y2, w2, h2) = clamp_menu_rect(6., 40., MENU_W, 600., 520., 360.);
        assert!(x2 >= EDGE_MARGIN && x2 + w2 <= 520. - EDGE_MARGIN + 0.01);
        assert!(y2 >= EDGE_MARGIN && y2 + h2 <= 360. - EDGE_MARGIN + 0.01);
        assert!(h2 >= MIN_MENU_H);

        // Non-finite inputs never produce NaN.
        let (x3, y3, w3, h3) = clamp_menu_rect(0., 0., MENU_W, 300., f32::NAN, f32::INFINITY);
        assert!(x3.is_finite() && y3.is_finite() && w3.is_finite() && h3.is_finite());
    }

    /// B-04: every hint in the Windows App Menu is formatted from `Keymap::for_pc()`, never
    /// hand-typed out of step with the keymap.
    #[test]
    fn every_menu_hint_matches_pc_keymap() {
        assert_eq!(format_pc_accel("ctrl-t"), "Ctrl+T");
        assert_eq!(format_pc_accel("ctrl-shift-n"), "Ctrl+Shift+N");
        assert_eq!(format_pc_accel("ctrl-alt-b"), "Ctrl+Alt+B");
        assert_eq!(format_pc_accel("ctrl-+"), "Ctrl++");
        assert_eq!(format_pc_accel("ctrl--"), "Ctrl+-");
        assert_eq!(format_pc_accel("ctrl-,"), "Ctrl+,");
        assert_eq!(format_pc_accel("alt-1"), "Alt+1");
        assert_eq!(format_pc_accel("ctrl-alt-left"), "Ctrl+Alt+Left");
        assert_eq!(format_pc_accel("f5"), "F5");

        let km = Hints::of(Chrome::Windows);
        let st = BrowserState::default();
        let rows = windows_rows(&st);
        let hint_of = |label: &str| {
            rows.iter()
                .find(|r| r.label == label)
                .and_then(|r| r.hint.as_deref())
        };
        assert_eq!(hint_of("New Tab"), Some("Ctrl+T"));
        assert_eq!(hint_of("New Private Tab"), Some("Ctrl+Shift+N"));
        assert_eq!(hint_of("Reopen Closed Tab"), Some("Ctrl+Shift+T"));
        assert_eq!(hint_of("History"), Some("Ctrl+Y"));
        assert_eq!(hint_of("Bookmarks"), Some("Ctrl+Alt+B"));
        assert_eq!(hint_of("Downloads"), Some("Ctrl+Shift+J"));
        assert_eq!(hint_of("Find on Page\u{2026}"), Some("Ctrl+F"));
        assert_eq!(hint_of("Print\u{2026}"), Some("Ctrl+P"));
        assert_eq!(hint_of("Zoom In"), Some("Ctrl++"));
        assert_eq!(hint_of("Zoom Out"), Some("Ctrl+-"));
        assert_eq!(hint_of("Actual Size"), Some("Ctrl+0"));
        assert_eq!(hint_of("Hide Sidebar"), Some("Ctrl+S"));
        assert_eq!(hint_of("Move Tabs to the Top"), Some("Ctrl+Shift+S"));
        assert_eq!(hint_of("Settings\u{2026}"), Some("Ctrl+,"));
        assert_eq!(hint_of("Quit Emblem"), Some("Ctrl+Shift+Q"));

        for row in &rows {
            if row.label.starts_with("Enable Spaces") {
                assert_eq!(row.hint, None);
                continue;
            }
            let expected = match &row.action {
                Some(MenuAction::Command { id, params }) => hint_for_command(&km, id, params),
                Some(MenuAction::FindOpen) => hint_for_window(&km, WindowAction::FindOpen),
                Some(MenuAction::Quit) => hint_for_system(&km, SystemAction::Quit),
                Some(
                    MenuAction::TogglePin | MenuAction::RenameTab(_) | MenuAction::OpenCard(_),
                )
                | None => None,
            };
            assert_eq!(
                row.hint, expected,
                "row `{}` drifted from Keymap::for_pc()",
                row.label
            );
        }
    }

    /// #28: the split rows show only with `split_view`, on both OSes, after the current-tab
    /// rows, with each OS's own hints (D-06), and every one passes its command's schema.
    #[test]
    fn the_split_rows_show_only_with_the_flag_and_carry_each_oss_hints() {
        use emblem_domain::{Event, Tab};
        use emblem_primitives::{Millis, SiteUrl};

        let registry = Registry::build(cmds::all()).unwrap();
        let mut st = BrowserState::default();
        st.settings.flags.split_view = false;
        let mut t1 = Tab::new(TabId(1), Millis(1));
        t1.url = SiteUrl::parse("https://example.com/").ok();
        st.apply(&Event::TabOpened(t1));
        st.apply(&Event::TabSelected {
            id: TabId(1),
            at: Millis(2),
        });
        const SPLIT: [&str; 8] = [
            "Split Current Page",
            "Focus Left Page",
            "Focus Right Page",
            "Focus Other Page",
            "Swap Pages",
            "Rotate Split",
            "Separate Split Tabs",
            "Close Both Pages",
        ];
        let labels = |rows: &[Row<MenuAction>]| -> Vec<String> {
            rows.iter().map(|r| r.label.clone()).collect()
        };
        for chrome in [Chrome::Mac, Chrome::Windows] {
            let off = rows_for_chrome(&st, chrome);
            assert!(
                !off.iter().any(|r| SPLIT.contains(&r.label.as_str())),
                "{chrome:?}: split rows with the flag off"
            );
            let mut on_state = st.clone();
            on_state.settings.flags.split_view = true;
            let on = rows_for_chrome(&on_state, chrome);
            // The same menu plus a rule and the eight rows, right after the current-tab rows.
            assert_eq!(on.len(), off.len() + 9, "{chrome:?}");
            let at = on
                .iter()
                .position(|r| r.label == "Split Current Page")
                .unwrap();
            assert_eq!(labels(&on[at..at + 8]), SPLIT, "{chrome:?}");
            assert_eq!(on[at - 1], Row::rule());
            assert_eq!(on[at - 2].label, "Copy as Markdown Link", "{chrome:?}");
            assert_eq!(on[at + 8], Row::rule());
            assert_eq!(on[at + 9].label, "History", "{chrome:?}");
            for row in &on[at..at + 8] {
                let Some(MenuAction::Command { id, params }) = &row.action else {
                    panic!("{}: not a command", row.label);
                };
                assert!(id.starts_with("split."), "{id}");
                let spec = registry.get(id).expect("registered command");
                assert!(spec.check_params(params).is_ok(), "{id} {params}");
            }
            let hints: Vec<Option<&str>> =
                on[at..at + 8].iter().map(|r| r.hint.as_deref()).collect();
            let expected: [Option<&str>; 8] = match chrome {
                Chrome::Mac => [
                    Some("\u{2325}\u{2318}N"),
                    Some("\u{2303}\u{2190}"),
                    Some("\u{2303}\u{2192}"),
                    None,
                    None,
                    None,
                    None,
                    None,
                ],
                // Ctrl+Left/Right are word moves on a PC: no key for Focus Left/Right.
                Chrome::Windows => [Some("Ctrl+Alt+N"), None, None, None, None, None, None, None],
            };
            assert_eq!(hints, expected, "{chrome:?}");

            // With a Rows split on screen, the two focus rows read "Focus Top Page" / "Focus
            // Bottom Page" while keeping the same `split.focus` commands and hints.
            let mut stacked = on_state.clone();
            stacked.apply(&Event::TabOpened(Tab::new(TabId(2), Millis(2))));
            stacked.apply(&Event::SplitMade {
                left: TabId(1),
                right: TabId(2),
            });
            stacked.apply(&Event::TabSelected {
                id: TabId(1),
                at: Millis(3),
            });
            stacked.apply(&Event::SplitRotated { tab: TabId(1) });
            let stacked_rows = rows_for_chrome(&stacked, chrome);
            let s_at = stacked_rows
                .iter()
                .position(|r| r.label == "Split Current Page")
                .unwrap();
            assert_eq!(
                labels(&stacked_rows[s_at + 1..s_at + 3]),
                ["Focus Top Page", "Focus Bottom Page"],
                "{chrome:?}"
            );
        }
    }

    /// Issue #7: the menu has the page's bookmark row on both systems, in the words of the Mac's
    /// menu bar and with the system's own key, and none for a page that is never kept.
    #[test]
    fn the_page_row_adds_or_edits_and_a_private_page_has_none() {
        let mut st = BrowserState::default();
        let mut tab = emblem_domain::Tab::new(TabId(1), emblem_primitives::Millis(0));
        tab.url = Some(emblem_primitives::SiteUrl::parse("https://a.example/").unwrap());
        st.strip.tabs.push(tab);
        st.strip.selected = Some(TabId(1));
        let row = |st: &BrowserState, chrome| {
            rows_for_chrome(st, chrome)
                .into_iter()
                .find(|r| r.action == Some(MenuAction::cmd("bookmark.add")))
                .map(|r| (r.label, r.hint.unwrap_or_default()))
        };
        let said = |words: &str, key: &str| Some((words.to_owned(), key.to_owned()));
        assert_eq!(
            row(&st, Chrome::Windows),
            said("Add This Page", "Ctrl+Shift+B")
        );
        let page = emblem_primitives::SiteUrl::parse("https://a.example/").unwrap();
        st.bookmarks
            .add(emblem_domain::BookmarkTree::ROOT, "A", &page)
            .unwrap();
        let edit = "Edit Bookmark\u{2026}";
        assert_eq!(row(&st, Chrome::Windows), said(edit, "Ctrl+Shift+B"));
        assert_eq!(row(&st, Chrome::Mac), said(edit, "\u{21e7}\u{2318}B"));
        st.strip.tabs[0].private = true;
        assert_eq!(row(&st, Chrome::Windows), None);
    }

    /// G-07: Windows App Menu exposes Pin/Unpin, Duplicate, Rename, Close Other Tabs, Copy Clean
    /// Link, Copy as Markdown Link, and Move Tab to Space with valid engine schemas.
    #[test]
    fn current_tab_actions_and_move_to_space_follow_state_and_pass_schemas() {
        use emblem_domain::{Event, Space, Spaces, Tab};
        use emblem_primitives::{Millis, SiteUrl, SpaceId};

        let registry = Registry::build(cmds::all()).unwrap();
        let mut st = BrowserState::default();
        st.settings.flags.spaces = true;
        st.spaces = Spaces::from_parts(
            vec![
                Space {
                    id: SpaceId::FIRST,
                    name: "Personal".to_owned(),
                    icon: "🏠".to_owned(),
                    shares_sign_ins: true,
                    agent: false,
                    accent: 0,
                    new_tab: None,
                },
                Space {
                    id: SpaceId::from_raw(2),
                    name: "Work".to_owned(),
                    icon: "💼".to_owned(),
                    shares_sign_ins: true,
                    agent: false,
                    accent: 2,
                    new_tab: None,
                },
            ],
            SpaceId::FIRST,
        );
        let mut t1 = Tab::new(TabId(1), Millis(1));
        t1.url = SiteUrl::parse("https://example.com/article").ok();
        let t2 = Tab::new(TabId(2), Millis(2));
        st.apply(&Event::TabOpened(t1));
        st.apply(&Event::TabOpened(t2));
        st.apply(&Event::TabSelected {
            id: TabId(1),
            at: Millis(3),
        });

        let rows = windows_rows(&st);
        let has = |label: &str| rows.iter().any(|r| r.label == label);
        assert!(has("Pin Tab"));
        assert!(has("Duplicate Tab"));
        assert!(has("Rename Tab\u{2026}"));
        assert!(has("Close Other Tabs"));
        assert!(has("Copy Clean Link"));
        assert!(has("Copy as Markdown Link"));
        assert!(has("Move Tab to Work"));
        assert!(!has("Move Tab to Personal"));

        for row in &rows {
            if let Some(MenuAction::Command { id, params }) = &row.action {
                let spec = registry.get(id).expect("registered command");
                assert!(spec.check_params(params).is_ok(), "{id} {params}");
            }
        }

        // Pinned tab flips label to Unpin Tab.
        st.apply(&Event::TabPinned {
            id: TabId(1),
            pinned: true,
        });
        assert!(windows_rows(&st).iter().any(|r| r.label == "Unpin Tab"));

        // A muted one, Mute Tab to Unmute Tab (#6).
        assert!(has("Mute Tab"));
        st.apply(&Event::TabMuted {
            id: TabId(1),
            muted: true,
        });
        assert!(windows_rows(&st).iter().any(|r| r.label == "Unmute Tab"));
    }
}
