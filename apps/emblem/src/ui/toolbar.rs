//! The toolbar at the top of the page's card (P6, Left mode): the sidebar toggle, back, forward and
//! reload (which becomes stop while the page loads), then the address pill, centred. The right
//! side is empty. The toolbar is the card's top: it is drawn in the card's colour with a hairline
//! under it (the accent while the selected page loads), and the page starts under the hairline.
//!
//! **The pure part** is `geometry` (where the buttons end, where the pill goes and how wide: the
//! pill is centred and at most `PILL_MAX_W` wide and shrinks as the window narrows; where centring
//! would leave it under `PILL_MIN_W` it stays `PILL_MIN_W` wide, left-anchored next to the buttons
//! (so its width never grows as the toolbar loses a point), and it hides when even that does not
//! fit; the buttons stay) and `button_states` (which buttons act and whether reload shows as stop).
//! `toolbar` builds the element from them.
//!
//! **What the toolbar does not know.** History depth: the engine does not keep whether a tab can
//! go back or forward (WebKit's `canGoBack` is not reported), so a button is enabled where its
//! command can act at all (the tab has a page and is not a reader) and the command ends in nothing
//! at the end of the history (in the devlog's Still open). While the selected page loads, reload
//! shows as stop and runs `tab.stop` (`STOP_COMMAND`, P3e), which ends the load.
//!
//! The toolbar's empty parts move the window (`drag_area`), like the sidebar's top row; the
//! lights' room (`Plan::toolbar_inset`) is one of them. A click on a button ends an edit of the
//! pill, closes its suggestions and gives the keyboard back to the page (`tab_row::run`, the way a
//! click on a tab row does), whatever the button does.

use emblem_domain::{BrowserState, Tab};
use gpui::{AnyElement, Entity, Hsla, MouseButton, Rgba, WeakEntity, div, prelude::*, px};
use serde_json::json;

use crate::app::Browser;
use crate::ui::icons::{Icon, icon};
use crate::ui::layout::TOOLBAR_H;
use crate::ui::tab_row::{Look, run, tints};
use crate::ui::theme::{FrameColours, Theme};
use crate::ui::window::{WindowView, drag_area};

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

/// The least width of a toolbar that shows its pill: the padding, the four buttons and their gaps,
/// the gap before the pill, the pill at its least and the padding after it (the lights' room, where
/// there is one, comes before all of it). The window's minimum size is held to this in `layout`.
pub const TOOLBAR_MIN_W: f32 =
    PAD_LEFT + BUTTONS * BUTTON + (BUTTONS - 1.) * BUTTON_GAP + PILL_GAP + PILL_MIN_W + PAD_RIGHT;

/// The command the stop button runs (P3e): while the selected page loads, the reload button is a
/// stop button that runs it (`tab.stop`, which ends the load: the button turns back into reload).
pub const STOP_COMMAND: Option<&str> = Some("tab.stop");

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
/// `PILL_MAX_W` allows with `PILL_GAP` kept on both sides of it from the buttons. Where centring
/// would make it narrower than `PILL_MIN_W` it stays `PILL_MIN_W` wide, left-anchored at the gap
/// after the buttons (which is where the centred one is the moment it reaches that width, so
/// nothing jumps: P6 review layout L1), and where even that does not fit before the padding on the
/// right it is hidden. So its width never grows as the toolbar narrows, and the one jump is its
/// going. Never negative, never NaN.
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
    Geometry {
        buttons_end,
        pill: (width - PAD_RIGHT - from_left >= PILL_MIN_W).then_some((from_left, PILL_MIN_W)),
    }
}

/// `geometry`, also reserving `right_reserve` points at the right end of the toolbar (for Windows
/// caption buttons; `0` on macOS). The pill stays centred when it fits with `PILL_GAP` clear of
/// both sides, falls back to `PILL_MIN_W` left-anchored next to the buttons while it clears
/// `right_reserve + PAD_RIGHT`, and hides when even that does not fit.
pub fn geometry_with_right(width: f32, inset: f32, right_reserve: f32) -> Geometry {
    let right_reserve = length(right_reserve);
    if right_reserve == 0. {
        return geometry(width, inset);
    }
    let (width, inset) = (length(width), length(inset));
    let buttons_end = inset + PAD_LEFT + BUTTONS * BUTTON + (BUTTONS - 1.) * BUTTON_GAP;
    let from_left = buttons_end + PILL_GAP;
    let right_edge = (width - right_reserve).max(0.);
    let side_margin = from_left.max(right_reserve + PILL_GAP);
    let centred = PILL_MAX_W.min(width - 2. * side_margin);
    if centred >= PILL_MIN_W {
        return Geometry {
            buttons_end,
            pill: Some(((width - centred) / 2., centred)),
        };
    }
    Geometry {
        buttons_end,
        pill: (right_edge - PAD_RIGHT - from_left >= PILL_MIN_W).then_some((from_left, PILL_MIN_W)),
    }
}

/// The split buttons (Swap Pages, Rotate Split, Separate Split Tabs) shown at the toolbar's right
/// end while a split is on screen (#28): three buttons, kept `PILL_GAP` from the pill and
/// `PAD_RIGHT` (plus the Windows caption buttons' `right_reserve`) from the edge.
pub const SPLIT_BUTTONS_W: f32 = 3. * BUTTON + 2. * BUTTON_GAP;

/// Do the split buttons fit after a pill at `pill` (left edge, width) in a toolbar `width` wide with
/// `right_reserve` kept at its end? Without a pill they go where it would be, after the buttons.
pub fn split_buttons_fit(
    width: f32,
    buttons_end: f32,
    pill: Option<(f32, f32)>,
    right_reserve: f32,
) -> bool {
    let after = pill.map_or(buttons_end, |(x, w)| x + w);
    length(width) - after - length(right_reserve) >= PILL_GAP + SPLIT_BUTTONS_W + PAD_RIGHT
}

/// How much of the right end of a toolbar `width` wide the split buttons take (0 where they are not
/// shown), besides `right_reserve`: what the asking pill keeps clear of (`ask_bar::place`).
pub fn split_buttons_room(
    split_on: bool,
    width: f32,
    buttons_end: f32,
    pill: Option<(f32, f32)>,
    right_reserve: f32,
) -> f32 {
    if split_on && split_buttons_fit(width, buttons_end, pill, right_reserve) {
        SPLIT_BUTTONS_W + PAD_RIGHT
    } else {
        0.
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
    /// Reload acts: there is a tab that is not an internal page, a reader or a blank tab (which
    /// has no page; a sleeping or crashed one is woken by it).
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
        reload: tab.life != emblem_domain::Life::Internal && !tab.is_reader() && !tab.is_blank(),
        slot: if can_stop && tab.loading {
            ReloadSlot::Stop
        } else {
            ReloadSlot::Reload
        },
    }
}

/// The reload button as `states` say: its element id, its icon and the command a click runs. While
/// the page loads it is the stop button and runs `STOP_COMMAND`; otherwise reload, when it can act.
pub fn reload_button(states: ButtonStates) -> (&'static str, Icon, Option<&'static str>) {
    match (states.slot, STOP_COMMAND) {
        (ReloadSlot::Stop, Some(stop)) => ("toolbar-stop", Icon::Stop, Some(stop)),
        _ => (
            "toolbar-reload",
            Icon::Reload,
            states.reload.then_some("tab.reload"),
        ),
    }
}

/// The params a click on the button for `command` runs with: a Shift- or Option/Alt-click on
/// reload reloads past the caches (`{"fromOrigin": true}`, Reload Page From Origin, as Chrome's
/// Shift-click does), for a person who changed the page they are building; any other click runs
/// the command plain.
pub fn click_params(command: &str, shift: bool, alt: bool) -> serde_json::Value {
    if command == "tab.reload" && (shift || alt) {
        json!({ "fromOrigin": true })
    } else {
        json!({})
    }
}

/// The weak ink of an icon that has nothing to do.
fn dimmed(ink: Rgba) -> Hsla {
    Hsla::from(ink).opacity(0.4)
}

/// One button: the icon, a wash under the pointer, and (when it acts) the command it runs. The
/// click goes through `tab_row::run`: the command under `with_browser` (which catches a panic, R5),
/// then the window ends an edit of the pill, closes its suggestions and gives the page the keyboard
/// (P6 review layout L2: GPUI never blurs the pill for a click on something that cannot take focus).
fn button(
    (browser, root): (&Entity<Browser>, &WeakEntity<WindowView>),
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
    let (browser, root) = (browser.clone(), root.clone());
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
                .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                    let params = click_params(command, ev.modifiers.shift, ev.modifiers.alt);
                    run(&browser, &root, command, params, window, cx);
                })
        })
        .child(icon(glyph, px(ICON_SIZE), colour))
        .into_any_element()
}

/// Where the toolbar is and what it may do: its `width`, the lights' room `inset`
/// (`Plan::toolbar_inset`), and whether its empty parts move the window (`drags`: not in full
/// screen).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bar {
    pub width: f32,
    pub inset: f32,
    pub drags: bool,
    pub maximized: bool,
}

/// Optional child slots handed to [`toolbar`]: an optional leading button (Windows folded-sidebar
/// menu trigger) and the address pill field.
pub struct Slots {
    pub leading: Option<AnyElement>,
    pub field: Option<AnyElement>,
    /// The live agent sessions' indicator with **Stop** (ADR-010, `agent_sheet::indicator`), at the
    /// right end before the split buttons.
    pub trailing: Option<AnyElement>,
}

/// The toolbar element: `slots.field` is the address pill's field box (the window's, with its
/// suggestions canvas), placed at `geometry`'s pill; `None` where the pill is not shown (the new-tab
/// page has a search box of its own). `slots.leading` places an optional compact button before the
/// sidebar toggle (used on Windows when the sidebar is folded so the app menu stays reachable).
/// `bar` says where it is (`Bar`). The hairline under it is the accent while the selected page loads.
/// `root` is the window's view, which a click on a button reports to (`button`).
pub fn toolbar(
    browser: &Entity<Browser>,
    root: &WeakEntity<WindowView>,
    state: &BrowserState,
    theme: Theme,
    colours: &FrameColours,
    bar: Bar,
    slots: Slots,
) -> AnyElement {
    let Bar {
        width,
        inset,
        drags,
        maximized,
    } = bar;
    let Slots {
        leading,
        field,
        trailing,
    } = slots;
    let trailing = trailing.map(|t| {
        div()
            .relative()
            .flex_none()
            .overflow_hidden()
            .child(t)
            .child(crate::ui::ask_bar::measure_trailing())
    });
    let leading_w = if leading.is_some() {
        BUTTON + BUTTON_GAP
    } else {
        0.
    };
    let who = (browser, root);
    let tab = state.strip.selected_tab();
    let loading = tab.is_some_and(|t| t.loading);
    let states = button_states(tab, STOP_COMMAND.is_some());
    let reserve = crate::ui::win_caption::right_reserve(cfg!(windows));
    // The agent indicator is at the right end too: the pill makes room for it, or it would push the
    // caption buttons out of the window. Where the pill would not fit then, it keeps its place.
    let reserve = if trailing.is_some() {
        let with_indicator = reserve + crate::ui::ask_bar::trailing_room();
        if geometry_with_right(width, inset + leading_w, with_indicator)
            .pill
            .is_some()
        {
            with_indicator
        } else {
            reserve
        }
    } else {
        reserve
    };
    let place = geometry_with_right(width, inset + leading_w, reserve);
    let grab = |d: gpui::Div| if drags { drag_area() } else { d };
    let act = |on: bool, command: &'static str| on.then_some(command);
    let reload = reload_button(states);
    let buttons = [
        button(
            who,
            "toolbar-sidebar",
            Icon::Sidebar,
            Some("window.toggleSidebar"),
            theme,
        ),
        button(
            who,
            "toolbar-back",
            Icon::Back,
            act(states.back, "tab.back"),
            theme,
        ),
        button(
            who,
            "toolbar-forward",
            Icon::Forward,
            act(states.forward, "tab.forward"),
            theme,
        ),
        button(who, reload.0, reload.1, reload.2, theme),
    ];
    // Split view (#28): Swap Pages and Separate Split Tabs while a pair is on screen, at the right
    // end where the page never covers them (the divider's gap between the panes is too narrow).
    let split_on =
        crate::ui::split_view::shown(&state.strip, state.settings.flags.split_view).is_some();
    let split_buttons: Vec<AnyElement> =
        if split_on && split_buttons_fit(width, place.buttons_end, place.pill, reserve) {
            vec![
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(BUTTON_GAP))
                    .child(button(
                        who,
                        "toolbar-split-swap",
                        Icon::Swap,
                        Some("split.swap"),
                        theme,
                    ))
                    .child(button(
                        who,
                        "toolbar-split-rotate",
                        Icon::RotateSplit,
                        Some("split.rotate"),
                        theme,
                    ))
                    .child(button(
                        who,
                        "toolbar-split-separate",
                        Icon::Unsplit,
                        Some("split.separate"),
                        theme,
                    ))
                    .into_any_element(),
                div().flex_none().w(px(PAD_RIGHT)).into_any_element(),
            ]
        } else {
            Vec::new()
        };
    let captions = crate::ui::win_caption::controls(theme, maximized);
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
                .children(leading)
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
            .child(grab(div()).flex_1().h_full())
            .children(trailing)
            .children(split_buttons)
            .children(captions),
        _ => row
            .child(grab(div()).flex_1().h_full())
            .children(trailing)
            .children(split_buttons)
            .children(captions),
    }
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use emblem_domain::Life;
    use emblem_engine::{Registry, cmds};
    use emblem_primitives::{Millis, SiteUrl, TabId};

    fn pill(width: f32, inset: f32) -> Option<(f32, f32)> {
        geometry(width, inset).pill
    }

    /// The split buttons fit at the right end beside a centred pill, not where the pill already
    /// reaches the edge, and the Windows caption buttons' room is kept.
    #[test]
    fn the_split_buttons_fit_beside_a_centred_pill_only() {
        let g = geometry(1000., 0.);
        assert!(split_buttons_fit(1000., g.buttons_end, g.pill, 0.));
        // A left-anchored minimum pill in a narrow toolbar: no room after it.
        // (340 wide: the pill is PILL_MIN_W at the gap after the buttons, 67 pt left after it.)
        let narrow = geometry(340., 0.);
        assert!(narrow.pill.is_some());
        assert!(!split_buttons_fit(
            340.,
            narrow.buttons_end,
            narrow.pill,
            0.
        ));
        // Room taken by caption buttons counts.
        assert!(!split_buttons_fit(1000., g.buttons_end, g.pill, 200.));
        // No pill: after the buttons.
        assert!(split_buttons_fit(400., 121., None, 0.));
        assert!(!split_buttons_fit(150., 121., None, 0.));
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

    /// Where centring would leave the pill under 140, it stays 140 wide next to the buttons (it does
    /// not take what is left: that made it jump wider as the window narrowed, P6 review layout L1);
    /// it hides under 140 of room.
    #[test]
    fn the_pill_stays_140_next_to_the_buttons_then_hides() {
        // Centring gives 320 - 266 = 54: too narrow. Kept at the minimum, left-anchored at 133.
        assert_eq!(pill(320., 0.), Some((133., 140.)));
        // Where centring just reaches 140 it is the same pill (the continuity of the test below).
        assert_eq!(pill(406., 0.), Some((133., 140.)));
        assert_eq!(pill(407., 0.), Some((133., 141.)));
        // The edge where the minimum still fits before the right padding: 133 + 140 + 8 = 281.
        assert_eq!(pill(281., 0.), Some((133., 140.)));
        assert_eq!(pill(280.9, 0.), None);
        // A window at its minimum with the sidebar folded: the card is 508 wide and the lights
        // take 72: 205 on the left, so centring is out (98 wide); the pill is the 140 minimum.
        assert_eq!(pill(508., 72.), Some((205., 140.)));
        // Narrower still: hidden, the buttons stay where they are.
        assert_eq!(pill(250., 0.), None);
        assert_eq!(pill(0., 0.), None);
        assert_eq!(geometry(250., 0.).buttons_end, 121.);
    }

    /// P6 review layout L1: as the toolbar narrows by a point, the pill never grows and never moves
    /// by more than half a point, until it goes (the one jump is the pill vanishing under 140 of
    /// room). The old squeezed branch took what was left (264 at 405, 140 at 406).
    #[test]
    fn the_pill_never_jumps_wider_as_the_toolbar_narrows() {
        for inset in [0., 72., 78., 300.] {
            let mut last: Option<(f32, f32)> = None;
            let mut hid_at = None;
            for step in 0..4_000_u16 {
                let width = f32::from(step) * 0.5;
                let now = pill(width, inset);
                if let (Some((x0, w0)), Some((x1, w1))) = (last, now) {
                    assert!(
                        w1 + 1e-3 >= w0 && w1 - w0 <= 0.5 + 1e-3,
                        "inset {inset}, width {width}: the pill went {w0} -> {w1}"
                    );
                    assert!(
                        (x1 - x0).abs() <= 0.25 + 1e-3,
                        "inset {inset}, width {width}: the pill moved {x0} -> {x1}"
                    );
                }
                if last.is_none() && now.is_some() {
                    hid_at = Some(width);
                }
                // Once it shows it shows at every wider width.
                assert!(last.is_none() || now.is_some(), "inset {inset}, {width}");
                last = now;
            }
            // It appears exactly where its minimum fits (the buttons, the gap, 140 and the padding).
            let from_left = geometry(0., inset).buttons_end + PILL_GAP;
            assert_eq!(hid_at, Some(from_left + PILL_MIN_W + PAD_RIGHT), "{inset}");
        }
    }

    /// The least toolbar that shows a pill is the constant the window's minimum is held to.
    #[test]
    fn the_least_toolbar_that_has_a_pill_is_the_constant() {
        assert_eq!(TOOLBAR_MIN_W, 281.);
        assert!(pill(TOOLBAR_MIN_W, 0.).is_some());
        assert!(pill(TOOLBAR_MIN_W - 0.5, 0.).is_none());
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
        // A blank tab (P6 F3: no address, no view) has no page to move in and none to reload:
        // `tab.reload` does nothing there, so the button is off like the other three.
        let blank = tab(Life::Record, None);
        assert!(blank.is_blank());
        let s = button_states(Some(&blank), true);
        assert_eq!((s.back, s.forward, s.reload), (false, false, false));
        assert_eq!(s.slot, ReloadSlot::Reload);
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
        // P3e: the engine has a stop, and the toolbar uses it.
        assert_eq!(STOP_COMMAND, Some("tab.stop"));
    }

    /// P3e: while the selected page loads, the slot is Stop and a click runs `tab.stop`; once the
    /// load ends it is reload again.
    #[test]
    fn a_shift_or_option_click_on_reload_reloads_past_the_caches() {
        let hard = json!({ "fromOrigin": true });
        assert_eq!(click_params("tab.reload", true, false), hard);
        assert_eq!(click_params("tab.reload", false, true), hard);
        assert_eq!(click_params("tab.reload", false, false), json!({}));
        // Only reload: a Shift-click on back or stop is a plain click.
        assert_eq!(click_params("tab.back", true, true), json!({}));
        assert_eq!(click_params("tab.stop", true, false), json!({}));
    }

    #[test]
    fn the_stop_button_runs_tab_stop_while_the_page_loads() {
        let mut t = tab(Life::Active, Some("https://a.example/"));
        t.loading = true;
        let (id, _, command) = reload_button(button_states(Some(&t), STOP_COMMAND.is_some()));
        assert_eq!((id, command), ("toolbar-stop", Some("tab.stop")));
        t.loading = false;
        let (id, _, command) = reload_button(button_states(Some(&t), STOP_COMMAND.is_some()));
        assert_eq!((id, command), ("toolbar-reload", Some("tab.reload")));
        // An internal page loads nothing: reload, off.
        let page = tab(Life::Internal, Some("emblem://settings"));
        let (_, _, command) = reload_button(button_states(Some(&page), true));
        assert_eq!(command, None);
    }

    /// The toolbar's clicks go through `tab_row::run` (the command under `with_browser`, which
    /// catches a panic, then the window ends an edit of the pill, closes its suggestions and gives
    /// the page the keyboard: P6 review layout L2), and the commands are ones the registry has.
    #[test]
    fn every_button_runs_a_command_the_engine_has_and_tells_the_window() {
        let source = include_str!("toolbar.rs");
        let production = &source[..source.find("#[cfg(test)]").unwrap()];
        assert_eq!(production.matches("on_mouse_down(").count(), 1);
        assert_eq!(
            production.matches("run(&browser, &root, command,").count(),
            1
        );
        assert!(
            !production.contains("with_browser("),
            "a click that runs a command without telling the window leaves the pill editing"
        );
        assert!(
            !production.contains("cx.listener("),
            "a listener not under `guarded`"
        );
        let registry = Registry::build(cmds::all()).unwrap();
        for command in [
            "window.toggleSidebar",
            "tab.back",
            "tab.forward",
            "tab.reload",
            "tab.stop",
            "split.swap",
            "split.rotate",
            "split.separate",
        ] {
            assert!(production.contains(command), "{command}");
            assert!(
                registry.get(command).is_some(),
                "{command} is not a command"
            );
        }
    }

    /// P6 review layout L2: `toolbar` is handed the window's view (the click reports to it), and
    /// every button is made with it: the four, and split view's two (#28).
    #[test]
    fn the_toolbar_is_handed_the_window_so_a_click_can_end_an_edit() {
        let source = include_str!("toolbar.rs");
        let production = &source[..source.find("#[cfg(test)]").unwrap()];
        assert!(production.contains("root: &WeakEntity<WindowView>,"));
        // The four buttons' three multi-line calls, and the three split buttons' (deeper).
        assert_eq!(production.matches("            who,\n").count(), 6);
        assert_eq!(
            production.matches("                        who,\n").count(),
            3
        );
        assert!(production.contains("button(who, reload.0, reload.1, reload.2, theme)"));
        let window = include_str!("window.rs");
        let window = &window[..window.find("#[cfg(test)]").unwrap()];
        let call = &window[window.find("toolbar::toolbar(").unwrap()..];
        let call: String = call
            .chars()
            .take(120)
            .filter(|c| !c.is_whitespace())
            .collect();
        assert!(
            call.starts_with("toolbar::toolbar(&self.browser,&weak,"),
            "{call}"
        );
    }

    /// P7 W1: reserving room for Windows caption buttons keeps the pill clear of them at every
    /// width without breaking macOS's `right_reserve = 0` geometry.
    #[test]
    fn windows_caption_reserve_never_overlaps_the_pill() {
        let cap = crate::ui::win_caption::CAPTION_W;
        for width in (0..2000_u16).step_by(5).map(f32::from) {
            let g = geometry_with_right(width, 0., cap);
            if let Some((x, w)) = g.pill {
                assert!((PILL_MIN_W..=PILL_MAX_W).contains(&w), "{width}: {w}");
                assert!(x >= g.buttons_end + PILL_GAP - 1e-3, "{width}: {x}");
                assert!(x + w <= width - cap - PAD_RIGHT + 1e-3, "{width}: {x}+{w}");
            }
        }
        // Standard desktop width: pill is still centred at PILL_MAX_W with room for captions.
        assert_eq!(geometry_with_right(994., 0., cap).pill, Some((217., 560.)));
        // Narrow card where 140 pt pill would collide with caption buttons: hides cleanly.
        assert_eq!(geometry_with_right(320., 0., cap).pill, None);
    }
}
