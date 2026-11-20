//! The toolbar at the top of the page's card (P6, Left mode): the sidebar toggle, back, forward and
//! reload (which becomes stop while the page loads), then the address pill, centred. The right
//! side is empty. The toolbar is the card's top: it is drawn in the card's colour with a hairline
//! under it (the accent while the selected page loads), and the page starts under the hairline.
//!
//! **The pure part** is `geometry` (where the buttons end, where the pill goes and how wide: the
//! pill is centred and at most `PILL_MAX_W` wide, shrinks when the window narrows, moves right
//! when centring would leave it too narrow, and hides under `PILL_MIN_W`; the buttons stay) and
//! `button_states` (which buttons act and whether reload shows as stop). `toolbar` builds the
//! element from them.
//!
//! **What the toolbar does not know.** History depth: the engine does not keep whether a tab can
//! go back or forward (WebKit's `canGoBack` is not reported), so a button is enabled where its
//! command can act at all (the tab has a page and is not a reader) and the command ends in nothing
//! at the end of the history. There is no `tab.stop` command either (the engine has no stop), so
//! reload shows as stop only where `STOP_COMMAND` names one. Both are in the devlog's Still open.
//!
//! The toolbar's empty parts move the window (`drag_area`), like the sidebar's top row; the
//! lights' room (`Plan::toolbar_inset`) is one of them.

use emblem_domain::{BrowserState, Tab};
use gpui::{AnyElement, Entity, Hsla, MouseButton, Rgba, div, prelude::*, px};
use serde_json::json;

use crate::app::{Browser, with_browser};
use crate::ui::icons::{Icon, icon};
use crate::ui::layout::TOOLBAR_H;
use crate::ui::tab_row::{Look, tints};
use crate::ui::theme::{FrameColours, Theme};
use crate::ui::window::drag_area;

/// A button's hit square, in points.
pub const BUTTON: f32 = 28.;
/// The icons' size: thin outlines on a 16 pt grid.
pub const ICON_SIZE: f32 = 16.;
/// The gap between two buttons.
pub const BUTTON_GAP: f32 = 2.;
/// How many buttons: the sidebar toggle, back, forward, reload or stop.
const BUTTONS: f32 = 4.;
/// The padding before the first button (after the lights' room, if any) and after the pill. The
/// reference's first icon sits about 17 pt in from the card's edge: a 28 pt button 3 pt in.
pub const PAD_LEFT: f32 = 3.;
pub const PAD_RIGHT: f32 = 8.;
/// The least gap between the buttons and the pill.
pub const PILL_GAP: f32 = 12.;
/// The pill is never wider than this.
pub const PILL_MAX_W: f32 = 560.;
/// Under this the pill is hidden (the buttons stay).
pub const PILL_MIN_W: f32 = 140.;
/// The pill's height: the toolbar's content (without its hairline, 32 pt) less a margin of 3 pt.
pub const PILL_H: f32 = 26.;

/// The command a stop button runs, where the engine has one. It has none yet (the engine has no
/// `tab.stop`: P6 is UI-only), so reload never shows as stop; set it to `Some("tab.stop")` when
/// the command exists and the button swaps with the page's loading.
pub const STOP_COMMAND: Option<&str> = None;

/// Where things go along the toolbar, in points from its left edge.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Geometry {
    /// Where the buttons end.
    pub buttons_end: f32,
    /// The pill's left edge and width, or `None` where it is hidden.
    pub pill: Option<(f32, f32)>,
}

/// A length as the layout can use it: finite and not negative.
fn length(v: f32) -> f32 {
    if v.is_finite() { v.max(0.) } else { 0. }
}

/// The toolbar of `width` points, whose first `inset` points are left empty for the window's
/// traffic lights (`Plan::toolbar_inset`). The pill is centred in the toolbar and as wide as
/// `PILL_MAX_W` allows with `PILL_GAP` kept on both sides of it from the buttons; where centring
/// would make it narrower than `PILL_MIN_W` it moves right, taking what is left of the toolbar up
/// to the padding on the right (the pill shrinks first); under `PILL_MIN_W` even then it is
/// hidden. Never negative, never NaN.
pub fn geometry(width: f32, inset: f32) -> Geometry {
    let (width, inset) = (length(width), length(inset));
    let buttons_end = inset + PAD_LEFT + BUTTONS * BUTTON + (BUTTONS - 1.) * BUTTON_GAP;
    let from_left = buttons_end + PILL_GAP;
    let centred = PILL_MAX_W.min(width - 2. * from_left);
    if centred >= PILL_MIN_W {
        return Geometry {
            buttons_end,
            pill: Some(((width - centred) / 2., centred)),
        };
    }
    let squeezed = PILL_MAX_W.min(width - PAD_RIGHT - from_left);
    Geometry {
        buttons_end,
        pill: (squeezed >= PILL_MIN_W).then_some((from_left, squeezed)),
    }
}

/// Reload, or stop while the page loads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReloadSlot {
    Reload,
    Stop,
}

/// What each button does now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ButtonStates {
    /// Back and forward act: the tab has a page and is not a reader.
    pub back: bool,
    pub forward: bool,
    /// Reload acts: there is a tab that is not an internal page or a reader (a sleeping or
    /// crashed one is woken by it).
    pub reload: bool,
    /// What the fourth button is.
    pub slot: ReloadSlot,
}

/// The buttons for the selected tab (`None`: there is none). `can_stop`: the engine has a stop
/// command (`STOP_COMMAND`), so a loading page shows stop in the reload's place.
pub fn button_states(tab: Option<&Tab>, can_stop: bool) -> ButtonStates {
    let Some(tab) = tab else {
        return ButtonStates {
            back: false,
            forward: false,
            reload: false,
            slot: ReloadSlot::Reload,
        };
    };
    let history = tab.life.has_view() && !tab.is_reader();
    ButtonStates {
        back: history,
        forward: history,
        reload: tab.life != emblem_domain::Life::Internal && !tab.is_reader(),
        slot: if can_stop && tab.loading {
            ReloadSlot::Stop
        } else {
            ReloadSlot::Reload
        },
    }
}

/// The weak ink of an icon that has nothing to do.
fn dimmed(ink: Rgba) -> Hsla {
    Hsla::from(ink).opacity(0.4)
}

/// One button: the icon, a wash under the pointer, and (when it acts) the command it runs. The
/// click goes through `with_browser`, which catches a panic (R5).
fn button(
    browser: &Entity<Browser>,
    id: &'static str,
    glyph: Icon,
    command: Option<&'static str>,
    theme: Theme,
) -> AnyElement {
    let colour = if command.is_some() {
        Hsla::from(theme.ink_dim)
    } else {
        dimmed(theme.ink_dim)
    };
    let browser = browser.clone();
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(BUTTON))
        .rounded(px(6.))
        .when_some(command, |d, command| {
            d.hover(|s| s.bg(tints(Look::Side, theme).hover))
                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                    with_browser(&browser, cx, |b, cx| b.ui(command, json!({}), cx));
                })
        })
        .child(icon(glyph, px(ICON_SIZE), colour))
        .into_any_element()
}

/// The toolbar element: `field` is the address pill's field box (the window's, with its
/// suggestions canvas), placed at `geometry`'s pill; `None` where the pill is not shown (the new-tab
/// page has a search box of its own). `inset` is the lights' room
/// (`Plan::toolbar_inset`); `drags` says whether the toolbar's empty parts move the window (not in
/// full screen). The hairline under it is the accent while the selected page loads.
pub fn toolbar(
    browser: &Entity<Browser>,
    state: &BrowserState,
    theme: Theme,
    colours: &FrameColours,
    (width, inset): (f32, f32),
    drags: bool,
    field: Option<AnyElement>,
) -> AnyElement {
    let tab = state.strip.selected_tab();
    let loading = tab.is_some_and(|t| t.loading);
    let states = button_states(tab, STOP_COMMAND.is_some());
    let place = geometry(width, inset);
    let grab = |d: gpui::Div| if drags { drag_area() } else { d };
    let act = |on: bool, command: &'static str| on.then_some(command);
    let reload = match (states.slot, STOP_COMMAND) {
        (ReloadSlot::Stop, Some(stop)) => ("toolbar-stop", Icon::Stop, Some(stop)),
        _ => (
            "toolbar-reload",
            Icon::Reload,
            act(states.reload, "tab.reload"),
        ),
    };
    let buttons = [
        button(
            browser,
            "toolbar-sidebar",
            Icon::Sidebar,
            Some("window.toggleSidebar"),
            theme,
        ),
        button(
            browser,
            "toolbar-back",
            Icon::Back,
            act(states.back, "tab.back"),
            theme,
        ),
        button(
            browser,
            "toolbar-forward",
            Icon::Forward,
            act(states.forward, "tab.forward"),
            theme,
        ),
        button(browser, reload.0, reload.1, reload.2, theme),
    ];
    let row = div()
        .id("toolbar")
        .flex()
        .flex_none()
        .items_center()
        .w_full()
        .h(px(TOOLBAR_H))
        .border_b_1()
        .border_color(if loading {
            theme.accent.into()
        } else {
            colours.hairline
        })
        // The lights' room, and the padding before the first button.
        .child(grab(div()).flex_none().w(px(inset + PAD_LEFT)).h_full())
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(BUTTON_GAP))
                .children(buttons),
        );
    match (place.pill, field) {
        (Some((x, pill_w)), Some(field)) => row
            .child(
                grab(div())
                    .flex_none()
                    .w(px(x - place.buttons_end))
                    .h_full(),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .w(px(pill_w))
                    .h(px(PILL_H))
                    .child(field),
            )
            .child(grab(div()).flex_1().h_full()),
        _ => row.child(grab(div()).flex_1().h_full()),
    }
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use emblem_domain::Life;
    use emblem_primitives::{Millis, SiteUrl, TabId};

    fn pill(width: f32, inset: f32) -> Option<(f32, f32)> {
        geometry(width, inset).pill
    }

    /// The pill is centred in the toolbar when it fits, at most `PILL_MAX_W` wide.
    #[test]
    fn the_pill_is_centred_and_capped_at_560() {
        // 1,000 wide, no inset: the buttons end at 121, so 133 is kept either side: 734 would fit,
        // the cap says 560, centred.
        assert_eq!(pill(1000., 0.), Some((220., 560.)));
        // At the cap's edge: 560 + 2 * 133 = 826.
        assert_eq!(pill(826., 0.), Some((133., 560.)));
        // Under it the pill shrinks and stays centred, with the same gap each side.
        assert_eq!(pill(700., 0.), Some((133., 434.)));
        let (x, w) = pill(600., 0.).unwrap();
        assert_eq!((x, w), (133., 334.));
        assert_eq!(x + w + x, 600.);
        // The lights' room (a folded sidebar) pushes the buttons and so the margins: 72 more.
        assert_eq!(pill(1200., 72.), Some((320., 560.)));
        assert_eq!(
            geometry(1200., 72.).buttons_end,
            72. + 3. + 4. * 28. + 3. * 2.
        );
    }

    /// Where centring would leave the pill under 140, it moves right and takes what is left; the
    /// pill shrinks first and hides under 140.
    #[test]
    fn the_pill_shrinks_then_hides_under_140() {
        // Centring gives 320 - 266 = 54: too narrow. Pushed right: 320 - 8 - 133 = 179.
        assert_eq!(pill(320., 0.), Some((133., 179.)));
        // The edge of the squeezed pill: 133 + 140 + 8 = 281 holds exactly 140.
        assert_eq!(pill(281., 0.), Some((133., 140.)));
        assert_eq!(pill(280.9, 0.), None);
        // A window at its minimum with the sidebar folded: the card is 508 wide and the lights
        // take 72: 205 on the left, so centring is out; the pill takes 508 - 8 - 205 = 295.
        assert_eq!(pill(508., 72.), Some((205., 295.)));
        // Narrower still: hidden, the buttons stay where they are.
        assert_eq!(pill(250., 0.), None);
        assert_eq!(pill(0., 0.), None);
        assert_eq!(geometry(250., 0.).buttons_end, 121.);
    }

    /// The least the pill is, wherever it shows, is 140 pt, and it never reaches the buttons or
    /// the right padding, for any width, inset and for numbers that are not.
    #[test]
    fn the_pill_is_never_under_140_nor_over_the_buttons() {
        for inset in [0., 72., 78., 300.] {
            for width in (0..2000_u16).step_by(7).map(f32::from) {
                let g = geometry(width, inset);
                assert!(g.buttons_end.is_finite() && g.buttons_end >= 121.);
                if let Some((x, w)) = g.pill {
                    assert!(
                        (PILL_MIN_W..=PILL_MAX_W).contains(&w),
                        "{width} {inset}: {w}"
                    );
                    assert!(x >= g.buttons_end + PILL_GAP - 1e-3, "{width} {inset}: {x}");
                    assert!(x + w <= width - PAD_RIGHT + 1e-3, "{width} {inset}");
                }
            }
        }
        for odd in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -5.] {
            assert_eq!(geometry(odd, 0.).pill, None);
            assert_eq!(geometry(900., odd), geometry(900., 0.));
        }
    }

    fn tab(life: Life, url: Option<&str>) -> Tab {
        let mut t = Tab::new(TabId(1), Millis(0));
        t.life = life;
        t.url = url.map(|u| SiteUrl::parse(u).unwrap());
        t
    }

    /// Back and forward act on a tab with a page, reload on any tab the window can wake or
    /// reload; none of them on an internal page; nothing without a tab.
    #[test]
    fn the_buttons_act_where_their_commands_can() {
        let none = button_states(None, true);
        assert_eq!(
            (none.back, none.forward, none.reload, none.slot),
            (false, false, false, ReloadSlot::Reload)
        );
        let page = tab(Life::Active, Some("https://a.example/"));
        let on = button_states(Some(&page), false);
        assert_eq!((on.back, on.forward, on.reload), (true, true, true));
        let background = tab(Life::Background, Some("https://a.example/"));
        assert!(button_states(Some(&background), false).back);
        // No page yet: back and forward have nothing to move in, reload wakes the tab.
        for life in [
            Life::Record,
            Life::Sleeping,
            Life::Crashed {
                auto_reloaded: false,
            },
        ] {
            let t = tab(life, Some("https://a.example/"));
            let s = button_states(Some(&t), false);
            assert_eq!(
                (s.back, s.forward, s.reload),
                (false, false, true),
                "{life:?}"
            );
        }
        // An internal page is drawn, not loaded.
        let settings = tab(Life::Internal, Some("emblem://settings"));
        let s = button_states(Some(&settings), true);
        assert_eq!((s.back, s.forward, s.reload), (false, false, false));
        // A reader has no history and nothing to reload.
        let reader = tab(Life::Active, Some("emblem://reader?tab=1"));
        let s = button_states(Some(&reader), true);
        assert_eq!((s.back, s.forward, s.reload), (false, false, false));
    }

    /// Reload becomes stop while the page loads, where the engine can stop; where it cannot it
    /// stays reload.
    #[test]
    fn reload_becomes_stop_while_loading_where_the_engine_can_stop() {
        let mut t = tab(Life::Active, Some("https://a.example/"));
        assert_eq!(button_states(Some(&t), true).slot, ReloadSlot::Reload);
        t.loading = true;
        assert_eq!(button_states(Some(&t), true).slot, ReloadSlot::Stop);
        assert_eq!(button_states(Some(&t), false).slot, ReloadSlot::Reload);
        // Stop is only offered for a tab, and it is the same button (still enabled).
        assert!(button_states(Some(&t), true).reload);
        assert_eq!(button_states(None, true).slot, ReloadSlot::Reload);
        // Today the engine has no stop.
        assert_eq!(STOP_COMMAND, None);
    }

    /// The toolbar's clicks are forwarded through `with_browser` (which catches a panic) and the
    /// commands are ones the registry has.
    #[test]
    fn every_button_runs_a_command_the_engine_has_through_with_browser() {
        let source = include_str!("toolbar.rs");
        let production = &source[..source.find("#[cfg(test)]").unwrap()];
        assert_eq!(production.matches("on_mouse_down(").count(), 1);
        assert_eq!(production.matches("with_browser(").count(), 1);
        assert!(
            !production.contains("cx.listener("),
            "a listener not under `guarded`"
        );
        for command in [
            "window.toggleSidebar",
            "tab.back",
            "tab.forward",
            "tab.reload",
        ] {
            assert!(production.contains(command), "{command}");
        }
    }
}
