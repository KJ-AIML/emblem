//! Windows App Menu (Option A, P7 S4): replaces the empty macOS traffic-light gap at the top-left
//! of the sidebar with a clickable Emblem header button (`[Peel] Emblem ⌄`, or the current space
//! name when `spaces` is on) and provides a compact Peel trigger in the toolbar / top strip when
//! the sidebar is folded or tabs are on top.
//!
//! Because Windows has no global macOS menu bar, pressing the trigger opens a `WinMenuPanel` inside
//! an `Overlay` child window (so it floats cleanly above WebView2 and is never clipped by a narrow
//! sidebar) exposing New Tab, Private Tab, Reopen Closed Tab, History, Bookmarks, Downloads, Find,
//! Zoom, Sidebar/Tabs layout toggles, Spaces & Profiles (respecting R6), Settings (`Ctrl+,`),
//! Welcome, and Quit (`Ctrl+Shift+Q`).
//!
//! Pure data and geometry (`header_label`, `rows_for`, `estimated_height`, `clamp_menu_rect`) are
//! platform-independent and unit-tested on every OS; macOS never draws or opens the trigger/overlay.

use emblem_domain::BrowserState;
use gpui::{
    AnyElement, App, Bounds, Context, FocusHandle, FontWeight, Hsla, KeyDownEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, Pixels, Render, ScrollHandle, Subscription, Window,
    WindowHandle, div, point, prelude::*, px, size,
};
use serde_json::{Value, json};

use crate::menu::{CardKind, MenuModel};
use crate::platform::sys::trampoline;
use crate::ui::guarded;
use crate::ui::icons::{Icon, icon};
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

/// The label shown next to the Peel mark in the Windows sidebar top row: the current space name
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

/// Builds the ordered menu rows for `state`, using PC shortcut hints matching `Keymap::for_pc()`.
///
/// R6: when `flags.spaces` is off, profile/space management stays behind a Settings entry pointing
/// to `emblem://settings` instead of enabling the feature silently.
pub fn rows_for(state: &BrowserState) -> Vec<Row<MenuAction>> {
    let model = MenuModel::of(state);
    let mut rows = vec![
        Row::item("New Tab", MenuAction::cmd("tab.new")).hint("Ctrl+T"),
        Row::item("New Private Tab", MenuAction::cmd("tab.newPrivate")).hint("Ctrl+Shift+N"),
        Row::item("Reopen Closed Tab", MenuAction::cmd("tab.reopen")).hint("Ctrl+Shift+T"),
        Row::rule(),
        Row::item(
            "History",
            MenuAction::cmd_with("page.open", json!({ "page": "history" })),
        )
        .hint("Ctrl+Y"),
        Row::item(
            "Bookmarks",
            MenuAction::cmd_with("page.open", json!({ "page": "bookmarks" })),
        )
        .hint("Ctrl+Alt+B"),
        Row::item(
            "Downloads",
            MenuAction::cmd_with("page.open", json!({ "page": "downloads" })),
        )
        .hint("Ctrl+Shift+J"),
        Row::rule(),
        Row::item("Find on Page\u{2026}", MenuAction::FindOpen).hint("Ctrl+F"),
        Row::item("Print\u{2026}", MenuAction::cmd("page.print")).hint("Ctrl+P"),
        Row::item(
            "Zoom In",
            MenuAction::cmd_with("page.zoom", json!({ "step": "in" })),
        )
        .hint("Ctrl++"),
        Row::item(
            "Zoom Out",
            MenuAction::cmd_with("page.zoom", json!({ "step": "out" })),
        )
        .hint("Ctrl+-"),
        Row::item(
            "Actual Size",
            MenuAction::cmd_with("page.zoom", json!({ "step": "reset" })),
        )
        .hint("Ctrl+0"),
        Row::rule(),
        Row::item(
            model.sidebar_words(),
            MenuAction::cmd("window.toggleSidebar"),
        )
        .hint("Ctrl+S"),
        Row::item(
            model.tabs_position_words(),
            MenuAction::cmd("window.toggleTabsPosition"),
        )
        .hint("Ctrl+Shift+S"),
        Row::item(
            "Show Bookmarks Bar",
            MenuAction::cmd_with("settings.set", model.bookmarks_bar_params()),
        )
        .checked(model.bookmarks_bar),
        Row::rule(),
    ];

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
    rows.push(
        Row::item(
            "Settings\u{2026}",
            MenuAction::cmd_with("page.open", json!({ "page": "settings" })),
        )
        .hint("Ctrl+,"),
    );
    rows.push(Row::item(
        "Welcome\u{2026}",
        MenuAction::cmd_with("page.open", json!({ "page": "welcome" })),
    ));
    rows.push(Row::item("Quit Emblem", MenuAction::Quit).hint("Ctrl+Shift+Q"));

    rows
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
/// Windows sidebar in place of the empty macOS traffic-light space.
pub fn header_button(
    label: &str,
    open: bool,
    theme: Theme,
    on_press: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let pills = tints(Look::Side, theme);
    let dim = Hsla::from(theme.ink_dim);
    div()
        .id("win-menu-header")
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .h(px(28.))
        .max_w(px(164.))
        .px(px(8.))
        .rounded(px(7.))
        .when(open, |d| d.bg(pills.selected))
        .when(!open, |d| d.hover(|s| s.bg(pills.hover)))
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            trampoline::guard(|| on_press(window, cx));
        })
        .child(mark::mark(px(16.), theme.dark))
        .child(
            div()
                .min_w(px(0.))
                .truncate()
                .text_size(px(13.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.ink)
                .child(label.to_owned()),
        )
        .child(icon(Icon::ChevronDown, px(12.), dim))
        .into_any_element()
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
            let rows = rows_for(state);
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
        let off_labels: Vec<String> = rows_for(&off).into_iter().map(|r| r.label).collect();
        assert!(
            off_labels
                .iter()
                .any(|l| l.contains("Enable Spaces & Profiles"))
        );
        assert!(!off_labels.iter().any(|l| l.starts_with("New Profile")));

        let mut on = BrowserState::default();
        on.settings.flags.spaces = true;
        on.profiles = two_profiles();
        let on_rows = rows_for(&on);
        assert!(on_rows.iter().any(|r| r.label == "Personal" && r.checked));
        assert!(on_rows.iter().any(|r| r.label == "Work" && !r.checked));
        assert!(on_rows.iter().any(|r| r.label.starts_with("New Profile")));
        assert!(on_rows.iter().any(|r| r.label.starts_with("New Space")));
    }

    #[test]
    fn dynamic_labels_follow_sidebar_tabs_position_and_bookmarks_bar() {
        let mut st = BrowserState::default();
        let rows = rows_for(&st);
        assert!(rows.iter().any(|r| r.label == "Hide Sidebar"));
        assert!(rows.iter().any(|r| r.label == "Move Tabs to the Top"));
        assert!(
            rows.iter()
                .any(|r| r.label == "Show Bookmarks Bar" && !r.checked)
        );

        st.sidebar_folded = true;
        st.settings.flags.bookmarks_bar = true;
        let rows2 = rows_for(&st);
        assert!(rows2.iter().any(|r| r.label == "Show Sidebar"));
        assert!(
            rows2
                .iter()
                .any(|r| r.label == "Show Bookmarks Bar" && r.checked)
        );

        st.settings.tabs_position = TabsPosition::Top;
        let rows3 = rows_for(&st);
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
}
