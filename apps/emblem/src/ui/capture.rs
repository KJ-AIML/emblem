//! What says that a page uses the camera, the microphone or the screen now (#80, `Hold::in_use`).
//!
//! - `indicator`: at the toolbar's right end, for the tab `BrowserState::capturing_tab` names: an
//!   icon for each device, the site when it is not the selected tab's, and **Stop**
//!   (`tab.stopCapture`). A click on the site goes to its tab. In the window's chrome, so no page
//!   covers it or draws one.
//! - `mark`: the same icons, small, in the tab's own row; `dot` on a pinned tab.
//!
//! Red, as recording is everywhere. A web engine that cannot say when a capture ends (Windows) never
//! sends `WebEvent::InUse`, so nothing is shown there rather than something that may be wrong.

use emblem_domain::{BrowserState, InUse, Tab};
use gpui::prelude::*;
use gpui::{AnyElement, App, Entity, FontWeight, MouseButton, MouseUpEvent, Window, div, px};
use serde_json::{Value, json};

use crate::app::{Browser, with_browser};
use crate::platform::sys::trampoline;
use crate::ui::icons::{Icon, icon};
use crate::ui::theme::Theme;

/// The widest a site's name gets in the indicator.
const SITE_MAX_W: f32 = 160.;

/// One icon for each thing in use.
fn icons(what: InUse) -> Vec<Icon> {
    [
        (what.camera, Icon::Camera),
        (what.microphone, Icon::Microphone),
        (what.screen, Icon::Screen),
    ]
    .into_iter()
    .filter_map(|(on, i)| on.then_some(i))
    .collect()
}

fn row(what: InUse, size: f32, theme: Theme) -> gpui::Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(3.))
        .children(
            icons(what)
                .into_iter()
                .map(|i| icon(i, px(size), theme.warn.into())),
        )
}

/// The site the indicator names: none for the selected tab, whose address is beside it.
fn site(state: &BrowserState, tab: &Tab) -> Option<String> {
    (state.strip.selected != Some(tab.id)).then(|| {
        tab.url
            .as_ref()
            .and_then(|u| u.host_str())
            .unwrap_or("Another tab")
            .to_owned()
    })
}

/// What a click on the site runs: its space first, when the tab is in one that is not shown.
fn go_to(state: &BrowserState, tab: &Tab) -> Vec<(&'static str, Value)> {
    let elsewhere = state
        .parked
        .iter()
        .find(|(_, strip)| strip.get(tab.id).is_some())
        .filter(|_| state.settings.flags.spaces);
    elsewhere
        .map(|(space, _)| ("space.enter", json!({ "space": space })))
        .into_iter()
        .chain([("tab.select", json!({ "id": tab.id }))])
        .collect()
}

/// The toolbar's indicator (see the module docs).
pub fn indicator(
    state: &BrowserState,
    theme: Theme,
    browser: &Entity<Browser>,
) -> Option<AnyElement> {
    let tab = state.capturing_tab()?;
    let id = tab.id.0;
    let run = |calls: Vec<(&'static str, Value)>| {
        let browser = browser.clone();
        move |_: &MouseUpEvent, _: &mut Window, cx: &mut App| {
            trampoline::guard(|| {
                with_browser(&browser, cx, |b, cx| {
                    for (command, params) in &calls {
                        b.ui(command, params.clone(), cx);
                    }
                });
            });
        }
    };
    let shown = div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .px(px(6.))
        .text_size(px(11.))
        .text_color(theme.ink)
        .child(row(tab.hold.in_use, 14., theme))
        .children(site(state, tab).map(|name| {
            div()
                .id("capture-site")
                .flex_none()
                .max_w(px(SITE_MAX_W))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .hover(|s| s.text_color(theme.accent))
                .on_mouse_up(MouseButton::Left, run(go_to(state, tab)))
                .child(name)
        }))
        .child(
            div()
                .id("capture-stop")
                .flex_none()
                .px(px(8.))
                .py(px(2.))
                .rounded(px(5.))
                .border_1()
                .border_color(theme.rule)
                .font_weight(FontWeight::MEDIUM)
                .hover(|s| s.bg(theme.tab_hover))
                .on_mouse_up(
                    MouseButton::Left,
                    run(vec![("tab.stopCapture", json!({ "id": id }))]),
                )
                .child("Stop"),
        );
    Some(shown.into_any_element())
}

/// The mark on a pinned tab, whose tile has no room for icons: a dot in the corner a private tab's
/// dot is not in. The tile is its `relative` parent.
pub fn dot(tab: &Tab, theme: Theme) -> Option<AnyElement> {
    tab.hold.in_use.any().then(|| {
        div()
            .absolute()
            .top(px(4.))
            .left(px(4.))
            .size(px(7.))
            .rounded_full()
            .bg(theme.warn)
            .into_any_element()
    })
}

/// The mark in a tab's row.
pub fn mark(tab: &Tab, theme: Theme) -> Option<AnyElement> {
    let what = tab.hold.in_use;
    what.any().then(|| row(what, 12., theme).into_any_element())
}

#[cfg(test)]
mod tests {
    use super::*;
    use emblem_domain::{Hold, Strip};
    use emblem_primitives::{Millis, SiteUrl, SpaceId, TabId};

    /// Two spaces: the first is shown with `front` selected, and `away` is in the other.
    fn state(front: InUse, away: InUse) -> BrowserState {
        let tab = |id: u64, in_use| Tab {
            hold: Hold {
                in_use,
                ..Hold::default()
            },
            url: SiteUrl::parse(&format!("https://s{id}.example/")).ok(),
            ..Tab::new(TabId(id), Millis(0))
        };
        let mut state = BrowserState::default();
        state.settings.flags.spaces = true;
        state.strip.tabs = vec![tab(1, front)];
        state.strip.selected = Some(TabId(1));
        let parked = Strip {
            tabs: vec![tab(2, away)],
            ..Strip::default()
        };
        state.parked.insert(SpaceId::from_raw(2), parked);
        state
    }

    #[test]
    fn the_selected_tab_goes_first_and_another_is_named_and_one_click_away() {
        let on = InUse {
            camera: true,
            ..InUse::default()
        };
        let off = InUse::default();
        assert!(state(off, off).capturing_tab().is_none());

        let both = state(on, on);
        let tab = both.capturing_tab().unwrap();
        assert_eq!((tab.id, site(&both, tab)), (TabId(1), None));

        let away = state(off, on);
        let tab = away.capturing_tab().unwrap();
        assert_eq!(tab.id, TabId(2));
        assert_eq!(site(&away, tab).as_deref(), Some("s2.example"));
        assert_eq!(
            go_to(&away, tab),
            [
                ("space.enter", json!({ "space": 2 })),
                ("tab.select", json!({ "id": 2 })),
            ]
        );
    }

    #[test]
    fn each_thing_in_use_has_its_icon() {
        let all = InUse {
            camera: true,
            microphone: true,
            screen: true,
        };
        assert_eq!(icons(all), [Icon::Camera, Icon::Microphone, Icon::Screen]);
        let microphone = InUse {
            microphone: true,
            ..InUse::default()
        };
        assert_eq!(icons(microphone), [Icon::Microphone]);
        assert_eq!(icons(InUse::default()), []);
    }
}
